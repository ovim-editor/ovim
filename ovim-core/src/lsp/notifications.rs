//! LSP notification handling for LspManager
//!
//! This module contains all notification-related methods including:
//! - did_open, did_change, did_save, did_close
//! - Debouncing and flushing mechanisms
//! - Processing incoming notifications from servers

use super::{
    protocol, utils::compute_simple_diff, ChangeDebouncer, JsonRpcMessage, LspManager,
    LspNotification, ServerDocument, CHANGE_DEBOUNCE_MS, MAX_DOCUMENT_SIZE,
};
use anyhow::{anyhow, Result};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, PublishDiagnosticsParams, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentItem, Uri, VersionedTextDocumentIdentifier,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// Hard ceiling for lifecycle notifications (didOpen/didSave/didClose).
/// `LanguageServer::notify` never waits for the writer task any more (a
/// full outgoing queue fails fast with `OutgoingQueueFull`), so this is a
/// last line of defence for the editor tick that awaits these broadcasts
/// inline (OV-00333), not something a healthy or wedged server should hit.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// A didChange delivery failure for one server instance. `retryable` marks
/// backpressure (the server is alive but not draining stdin): the pending
/// change is re-armed with backoff. A closed outgoing channel or a dead
/// server instance cannot recover; treating those as transient used to
/// create a 150 ms retry loop that could grow `lsp.log` without bound.
struct DidChangeFailure {
    error: anyhow::Error,
    retryable: bool,
}

impl DidChangeFailure {
    fn terminal(error: impl Into<anyhow::Error>) -> Self {
        Self {
            error: error.into(),
            retryable: false,
        }
    }

    fn from_notify(error: anyhow::Error) -> Self {
        let retryable = super::server::LanguageServer::is_queue_full_error(&error);
        Self { error, retryable }
    }
}

/// Sends a notification with `NOTIFY_TIMEOUT` applied (OV-00333).
async fn notify_with_timeout(
    server: &super::LanguageServer,
    method: &str,
    params: serde_json::Value,
) -> Result<()> {
    notify_with_deadline(server, method, params, NOTIFY_TIMEOUT).await
}

async fn notify_with_deadline(
    server: &super::LanguageServer,
    method: &str,
    params: serde_json::Value,
    deadline: Duration,
) -> Result<()> {
    match tokio::time::timeout(deadline, server.notify(method, params)).await {
        Ok(result) => result,
        Err(_) => Err(anyhow!(
            "{} notification timed out after {:?} (server not reading stdin?)",
            method,
            deadline
        )),
    }
}

/// Projects workspace settings onto the sections a `workspace/configuration`
/// request asks for. `settings` is the full settings tree for the requesting
/// server (or `None` when ovim has no settings for it), resolved by the
/// caller from the server's language and workspace root.
fn workspace_configuration_values(
    settings: Option<&serde_json::Value>,
    params: Option<&serde_json::Value>,
) -> Vec<serde_json::Value> {
    let items = params
        .and_then(|params| params.get("items"))
        .and_then(serde_json::Value::as_array);
    let Some(items) = items else {
        return Vec::new();
    };
    let Some(settings) = settings else {
        return vec![serde_json::Value::Null; items.len()];
    };

    items
        .iter()
        .map(|item| {
            let Some(section) = item.get("section").and_then(serde_json::Value::as_str) else {
                return settings.clone();
            };
            section
                .split('.')
                .try_fold(settings, |value, key| value.get(key))
                .cloned()
                .unwrap_or(serde_json::Value::Null)
        })
        .collect()
}

impl LspManager {
    /// Sends `didOpen` for `uri` to the server `server_id`. A server that
    /// already holds the document is left alone, so repeated opens are
    /// harmless; a server that joins later (a companion, a restarted
    /// process) is brought up to date at the version already in flight.
    pub async fn did_open(
        &self,
        uri: Uri,
        server_id: &str,
        language_id: &str,
        version: i32,
        text: String,
    ) -> Result<()> {
        lsp_debug!(
            "LSP-NOTIFY",
            "textDocument/didOpen | URI: {} | Server: {} | Version: {} | Size: {} bytes",
            uri.as_str(),
            server_id,
            version,
            text.len()
        );

        // Check document size to prevent OOM
        if text.len() > MAX_DOCUMENT_SIZE {
            return Err(anyhow!(
                "Document '{}' too large: {} bytes (max {} bytes / {:.1} MB)",
                uri.as_str(),
                text.len(),
                MAX_DOCUMENT_SIZE,
                MAX_DOCUMENT_SIZE as f64 / (1024.0 * 1024.0)
            ));
        }

        // Atomically claim the document: insert into document_versions under
        // the lock so concurrent callers see the URI as already-claimed. The
        // per-server claim in `open_document_on_server` keeps them from each
        // sending a didOpen — a protocol violation. (OV-00210)
        let claimed = self.claim_document(&uri, version).await;
        let version = if claimed {
            self.forget_diagnostic_versions(&uri).await;
            version
        } else {
            self.get_last_sent_version(&uri).await.max(version)
        };

        let text: Arc<str> = Arc::from(text);
        match self
            .open_document_on_server(server_id, &uri, language_id, version, &text)
            .await
        {
            Ok(true) => {
                lsp_debug!("LSP-NOTIFY", "textDocument/didOpen sent successfully");
                self.last_sent_versions
                    .lock()
                    .await
                    .entry(uri)
                    .or_insert(version);
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(error) => {
                // Roll back so the next attempt isn't silently masked by the claim.
                if claimed {
                    self.document_versions.lock().await.remove(&uri);
                }
                Err(error)
            }
        }
    }

    /// Records the first claim on a document's version; false when the
    /// document was already claimed.
    async fn claim_document(&self, uri: &Uri, version: i32) -> bool {
        let mut versions = self.document_versions.lock().await;
        if versions.contains_key(uri) {
            return false;
        }
        versions.insert(uri.clone(), version);
        true
    }

    /// Sends `didOpen` to one server unless it already holds the document
    /// (or another caller is opening it). Returns whether it was sent.
    async fn open_document_on_server(
        &self,
        server_id: &str,
        uri: &Uri,
        language_id: &str,
        version: i32,
        text: &Arc<str>,
    ) -> Result<bool> {
        let key = (server_id.to_string(), uri.clone());
        match self.server_documents.entry(key.clone()) {
            dashmap::mapref::entry::Entry::Occupied(_) => return Ok(false),
            dashmap::mapref::entry::Entry::Vacant(entry) => {
                entry.insert(ServerDocument::default());
            }
        }
        let snapshot = ServerDocument {
            version: Some(version),
            text: Some(text.clone()),
        };

        // Clone the server out of the DashMap: holding the shard read guard
        // across the notify await blocks any concurrent server insert or
        // removal on that shard for the whole notify timeout.
        let Some(server) = self.server_handle(server_id) else {
            self.server_documents.remove(&key);
            return Err(anyhow::anyhow!("No server for language: {}", server_id));
        };

        // A server that did not ask for open/close notifications still holds
        // the document as far as bookkeeping goes; it is just never told.
        if !server.wants_open_close() {
            self.server_documents.insert(key, snapshot);
            return Ok(true);
        }

        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: uri.clone(),
                language_id: language_id.to_string(),
                version,
                text: text.to_string(),
            },
        };
        let sent = match serde_json::to_value(params) {
            Ok(params) => notify_with_timeout(&server, "textDocument/didOpen", params).await,
            Err(error) => Err(error.into()),
        };
        if let Err(error) = sent {
            self.server_documents.remove(&key);
            return Err(error);
        }

        // Record the exact text the server now holds — the baseline for all
        // future incremental diffs to this server (OV-00326).
        self.server_documents.insert(key, snapshot);
        Ok(true)
    }

    /// Sends textDocument/didChange to one server, diffing against the
    /// authoritative per-server baseline in `server_documents` (the exact text
    /// that server last received). Editor-side snapshots are never used as
    /// a diff baseline — they can lag or be poisoned by flush races, and an
    /// incremental edit computed against anything other than the server's
    /// real content corrupts the server's copy of the document (OV-00326).
    ///
    /// Returns `Ok(true)` if the notification was actually sent, or
    /// `Ok(false)` if the server already has this version or declines changes.
    async fn send_did_change_to_server(
        &self,
        uri: &Uri,
        server_id: &str,
        language_id: &str,
        text: &Arc<str>,
        version: i32,
    ) -> std::result::Result<bool, DidChangeFailure> {
        // Clone the server out of the DashMap before awaiting its state.
        let server = self
            .servers
            .get(server_id)
            .map(|entry| entry.value().clone())
            .ok_or_else(|| {
                DidChangeFailure::terminal(anyhow::anyhow!(
                    "No active server for language: {}",
                    server_id
                ))
            })?;

        match server.state().await {
            // The outgoing queue preserves ordering while a process is being
            // initialized. A healthy queue can accept the notification now;
            // a full one fails fast and is classified as retryable below.
            super::server::ServerState::Ready { .. }
            | super::server::ServerState::Spawning
            | super::server::ServerState::Initializing { .. } => {}
            super::server::ServerState::Failed { error, .. } => {
                return Err(DidChangeFailure::terminal(anyhow::anyhow!(
                    "LSP server {} failed: {}",
                    server_id,
                    error
                )));
            }
            super::server::ServerState::ShuttingDown => {
                return Err(DidChangeFailure::terminal(anyhow::anyhow!(
                    "LSP server {} is shutting down",
                    server_id
                )));
            }
            super::server::ServerState::Terminated => {
                return Err(DidChangeFailure::terminal(anyhow::anyhow!(
                    "LSP server {} has terminated",
                    server_id
                )));
            }
        }

        // A server that asked for no change notifications gets none (nor does
        // one that was never told about the document): it reads files itself.
        if !server.wants_changes() || !server.wants_open_close() {
            return Ok(false);
        }

        let key = (server_id.to_string(), uri.clone());
        let Some(baseline) = self
            .server_documents
            .get(&key)
            .map(|entry| entry.value().clone())
        else {
            // This server never saw the document (it started after the
            // primary opened it, or restarted): a didChange for an unopened
            // document is a protocol violation, so open it at this version.
            return self
                .open_document_on_server(server_id, uri, language_id, version, text)
                .await
                .map_err(DidChangeFailure::from_notify);
        };
        // Partial broadcast retries may revisit a server that already
        // accepted this version.
        if baseline.version.is_some_and(|sent| sent >= version) {
            return Ok(false);
        }

        let supports_incremental = server.supports_incremental_sync().await;
        let full_doc_size = text.len();
        let content_changes = match (supports_incremental, &baseline.text) {
            (true, Some(old)) => {
                // Coalesced edits can restore the previous text. Advance the
                // server's version with an empty insertion so its next
                // diagnostics carry the current version.
                let (range, new_text) = compute_simple_diff(old, text).unwrap_or_default();
                vec![TextDocumentContentChangeEvent {
                    range: Some(range),
                    range_length: None,
                    text: new_text,
                }]
            }
            _ => {
                if std::env::var("OVIM_LSP_DEBUG").is_ok() {
                    let reason = if !supports_incremental {
                        "server doesn't support incremental"
                    } else {
                        "no recorded server baseline"
                    };
                    crate::lsp_debug!(
                        "LSP-SYNC",
                        "Full sync ({}): {} bytes | File: {}",
                        reason,
                        full_doc_size,
                        uri.path()
                    );
                }
                vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: text.to_string(),
                }]
            }
        };

        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: uri.clone(),
                version,
            },
            content_changes,
        };

        crate::metrics::LSP_DIDCHANGE_TOTAL.inc();
        server
            .notify(
                "textDocument/didChange",
                serde_json::to_value(params).map_err(DidChangeFailure::terminal)?,
            )
            .await
            // A full outgoing queue is transient (retry with backoff); a
            // closed receiver means this server instance cannot consume a
            // later retry.
            .map_err(DidChangeFailure::from_notify)?;

        // The notification is in the server's ordered outgoing queue: record
        // `text` as this server's content so the next diff builds on it.
        self.server_documents.insert(
            key,
            ServerDocument {
                version: Some(version),
                text: Some(text.clone()),
            },
        );

        Ok(true)
    }

    /// Flushes pending changes for a document (sends immediately).
    /// Delegates to the broadcast flush — all servers in the document's
    /// group must receive the update or per-server baselines drift.
    pub async fn flush_pending_changes(&self, uri: &Uri) -> Result<()> {
        let language_id = {
            let Some(debouncer_arc) = self
                .change_debouncers
                .get(uri)
                .map(|entry| entry.value().clone())
            else {
                return Ok(());
            };
            let debouncer = debouncer_arc.lock().await;
            debouncer.language_id.clone()
        };
        self.flush_pending_changes_broadcast(uri, &language_id)
            .await
            .map(|_| ())
    }

    /// (Re)starts the debounce timer on a locked debouncer.
    fn schedule_flush(&self, debouncer: &mut ChangeDebouncer, uri: Uri, delay: Duration) {
        debouncer.cancel_timer();
        let flush_tx = self.flush_tx.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            // Timer expired - request flush via channel
            if let Err(e) = flush_tx.send(uri).await {
                lsp_error!("Debounce", "Error sending flush request: {}", e);
            }
        });
        debouncer.timer_handle = Some(handle);
    }

    fn restart_debounce_timer(&self, debouncer: &mut ChangeDebouncer, uri: Uri) {
        self.schedule_flush(debouncer, uri, Duration::from_millis(CHANGE_DEBOUNCE_MS));
    }

    /// Retry transient delivery failures with a bounded exponential delay.
    /// The ceiling keeps recovery responsive without turning a wedged server
    /// into a CPU and disk pressure source.
    fn restart_retry_timer(&self, debouncer: &mut ChangeDebouncer, uri: Uri) {
        const BASE_RETRY_MS: u64 = 500;
        const MAX_RETRY_MS: u64 = 30_000;

        let exponent = u32::from(debouncer.retry_attempts.min(6));
        let delay_ms = BASE_RETRY_MS
            .saturating_mul(2_u64.pow(exponent))
            .min(MAX_RETRY_MS);
        debouncer.retry_attempts = debouncer.retry_attempts.saturating_add(1);
        self.schedule_flush(debouncer, uri, Duration::from_millis(delay_ms));
    }

    /// Sends textDocument/didChange notification with debouncing.
    /// Coalesces rapid changes to reduce LSP traffic by ~1000x.
    ///
    /// **Version is bumped immediately** (not on flush) so that stale
    /// `publishDiagnostics` arriving during the debounce window are correctly
    /// rejected by `set_diagnostics()`.  The assigned version is stored in the
    /// debouncer and used when the flush finally sends the content (OV-00163).
    ///
    /// `old_text` semantics: `None` declares that the server-side content is
    /// not trustworthy (e.g. reload after an external write) and drops the
    /// recorded per-server baselines, forcing the next flush to send a full
    /// document update. `Some(_)` is accepted for API compatibility but the
    /// value itself is ignored — incremental diffs are always computed at
    /// flush time against `server_documents`, the text each server actually
    /// received (OV-00326).
    pub async fn did_change(
        &self,
        uri: Uri,
        language_id: &str,
        text: Arc<str>,
        old_text: Option<Arc<str>>,
    ) -> Result<()> {
        // Bump the LSP document version immediately so that set_diagnostics()
        // can reject stale diagnostics even before the debounce timer fires.
        let assigned_version = {
            let mut versions = self.document_versions.lock().await;
            let v = versions.entry(uri.clone()).or_insert(0);
            *v += 1;
            *v
        };
        {
            let mut local_edits = self.last_local_edit.lock().await;
            local_edits.insert(uri.clone(), std::time::Instant::now());
        }

        if old_text.is_none() {
            // No trustworthy baseline: force a full-document update on the
            // next flush for every server in this document's group.
            for mut entry in self.server_documents.iter_mut() {
                if entry.key().1 == uri {
                    entry.value_mut().text = None;
                }
            }
        }

        // Get or create the document's debouncer. The entry persists until
        // didClose — flushing takes the payload but never removes the entry,
        // so a concurrently queued edit can never be orphaned.
        let debouncer_arc = self
            .change_debouncers
            .entry(uri.clone())
            .or_insert_with(|| Arc::new(Mutex::new(ChangeDebouncer::new(language_id.to_string()))))
            .clone();

        let mut debouncer = debouncer_arc.lock().await;
        debouncer.pending = Some(super::PendingChange {
            text,
            version: assigned_version,
        });
        debouncer.retry_attempts = 0;
        self.restart_debounce_timer(&mut debouncer, uri);

        Ok(())
    }

    /// Sends textDocument/didSave notification
    pub async fn did_save(&self, uri: Uri, language_id: &str, text: Option<String>) -> Result<()> {
        // Flush any pending changes before saving
        self.flush_pending_changes(&uri).await?;

        let server = self
            .servers
            .get(language_id)
            .ok_or_else(|| anyhow::anyhow!("No server for language: {}", language_id))?;

        let params = DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier { uri },
            text,
        };

        notify_with_timeout(
            &server,
            "textDocument/didSave",
            serde_json::to_value(params)?,
        )
        .await?;

        Ok(())
    }

    /// Sends textDocument/didClose notification
    pub async fn did_close(&self, uri: Uri, language_id: &str) -> Result<()> {
        // Flush any pending changes before closing
        self.flush_pending_changes(&uri).await?;

        let server = self
            .servers
            .get(language_id)
            .ok_or_else(|| anyhow::anyhow!("No server for language: {}", language_id))?;

        let params = DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
        };

        notify_with_timeout(
            &server,
            "textDocument/didClose",
            serde_json::to_value(params)?,
        )
        .await?;

        // Clean up internal state
        let mut versions = self.document_versions.lock().await;
        versions.remove(&uri);
        drop(versions);
        self.last_sent_versions.lock().await.remove(&uri);
        self.forget_diagnostic_versions(&uri).await;

        // Remove debouncer for this document
        self.change_debouncers.remove(&uri);
        self.flush_gates.remove(&uri);
        self.server_documents.retain(|(_, u), _| u != &uri);
        self.last_local_edit.lock().await.remove(&uri);

        // Note: We keep diagnostics - they should remain visible even after file is closed

        Ok(())
    }

    // =========================================================================
    // Broadcast methods: send to ALL servers for a language (primary + companions)
    // =========================================================================

    /// Sends didOpen to the server group responsible for this document.
    /// Servers that already hold the document are skipped, so calling this
    /// again opens it on exactly the members that joined since (a companion
    /// that started late, a restarted server).
    pub async fn did_open_broadcast(
        &self,
        uri: Uri,
        language_id: &str,
        version: i32,
        text: String,
    ) -> Result<()> {
        // Check document size once
        if text.len() > MAX_DOCUMENT_SIZE {
            return Err(anyhow!(
                "Document too large: {} bytes (max {} bytes)",
                text.len(),
                MAX_DOCUMENT_SIZE
            ));
        }

        // Atomically claim the document so concurrent callers don't broadcast
        // duplicate notifications to every server in the group. The claim
        // is taken before any other check so duplicates short-circuit
        // regardless of transient server-registry state. (OV-00210)
        let claimed = self.claim_document(&uri, version).await;
        let version = if claimed {
            self.forget_diagnostic_versions(&uri).await;
            version
        } else {
            self.get_last_sent_version(&uri).await.max(version)
        };

        let server_ids = self.servers_for_document_uri(language_id, &uri);
        if server_ids.is_empty() {
            // Roll back the claim so a future broadcast (with servers
            // registered) is not silently masked.
            if claimed {
                self.document_versions.lock().await.remove(&uri);
            }
            return Err(anyhow!(
                "No servers for language '{}' matched document {}",
                language_id,
                uri.as_str()
            ));
        }

        let mut attempted = 0usize;
        let mut delivered = 0usize;
        let text: Arc<str> = Arc::from(text);
        for sid in &server_ids {
            match self
                .open_document_on_server(sid, &uri, language_id, version, &text)
                .await
            {
                Ok(true) => {
                    attempted += 1;
                    delivered += 1;
                }
                // Already open there, or being opened by a concurrent caller.
                Ok(false) => {}
                Err(e) => {
                    attempted += 1;
                    lsp_warn!("LSP-BROADCAST", "didOpen failed for server {}: {}", sid, e);
                }
            }
        }

        if attempted > 0 && delivered == 0 {
            // Every server refused (dead, wedged, or gone): keeping the claim
            // would make the document look open forever and mask the retry.
            if claimed {
                self.document_versions.lock().await.remove(&uri);
            }
            return Err(anyhow!(
                "didOpen for {} was not delivered to any server",
                uri.as_str()
            ));
        }

        // Initialize version tracking (once, shared) — version was claimed above.
        if delivered > 0 {
            self.last_sent_versions
                .lock()
                .await
                .entry(uri)
                .or_insert(version);
        }

        Ok(())
    }

    /// Sends didChange to all servers serving a language (debounced, shared timer)
    pub async fn did_change_broadcast(
        &self,
        uri: Uri,
        language_id: &str,
        text: Arc<str>,
        old_text: Option<Arc<str>>,
    ) -> Result<()> {
        // The debouncer is shared across all servers for a URI.
        // When the timer fires and flush happens, we send to all servers.
        // For now, reuse the existing debounce mechanism which sends to the primary.
        // The flush_pending_changes_broadcast will handle sending to all servers.
        self.did_change(uri, language_id, text, old_text).await
    }

    /// Flushes pending changes and broadcasts to all servers for the language.
    ///
    /// Uses the version that was pre-assigned in `did_change()` rather than
    /// re-incrementing.  This ensures the version in the didChange notification
    /// matches what `set_diagnostics()` already uses for staleness checks.
    ///
    /// Flushes are serialized per URI (`flush_gates`) so two flushes can
    /// never interleave their sends and deliver versions out of order. The
    /// debouncer entry itself is never removed here — `did_change()` may
    /// already hold a clone of its Arc, and removing the entry orphaned any
    /// edit queued concurrently with the flush (OV-00326).
    ///
    /// Returns the `(content, version)` that was actually sent to the LSP
    /// server, or `None` if there was nothing to flush.  Callers that record
    /// `synced_content` (e.g. inlay-hint / completion tasks) **must** use the
    /// returned content — the debouncer may have been updated by another thread
    /// since the caller captured its snapshot. On partial or total send
    /// retryable failure the pending change is re-armed with capped
    /// exponential backoff (unless a newer edit superseded it). Failed,
    /// terminated, or closed server instances are terminal: a replacement
    /// receives a fresh didOpen, so retrying the dead instance only creates
    /// an unbounded log/CPU loop.
    pub async fn flush_pending_changes_broadcast(
        &self,
        uri: &Uri,
        language_id: &str,
    ) -> Result<Option<(String, i32)>> {
        let Some(debouncer_arc) = self
            .change_debouncers
            .get(uri)
            .map(|entry| entry.value().clone())
        else {
            return Ok(None);
        };

        let gate = self
            .flush_gates
            .entry(uri.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _flush_permit = gate.lock().await;

        // Take the pending payload; the map entry stays so concurrent
        // did_change() calls keep landing in the same debouncer.
        let (text, version) = {
            let mut debouncer = debouncer_arc.lock().await;
            debouncer.cancel_timer();
            match debouncer.pending.take() {
                Some(pending) => (pending.text, pending.version),
                None => return Ok(None),
            }
        };

        let text_string = text.to_string();
        let server_ids = self.servers_for_document_uri(language_id, uri);
        let mut any_sent = false;
        let mut any_synced = false;
        let mut retryable_failure = false;
        for sid in &server_ids {
            match tokio::time::timeout(
                std::time::Duration::from_secs(5),
                self.send_did_change_to_server(uri, sid, language_id, &text, version),
            )
            .await
            {
                Ok(Ok(actually_sent)) => {
                    any_synced = true;
                    any_sent = any_sent || actually_sent;
                }
                Ok(Err(failure)) if failure.retryable => {
                    retryable_failure = true;
                    // Every keystroke can land here while the server is
                    // wedged; the server throttles this to one line per
                    // interval.
                    let warn = self
                        .servers
                        .get(sid.as_str())
                        .is_none_or(|server| server.should_warn_queue_full());
                    if warn {
                        lsp_warn!(
                            "LSP-BROADCAST",
                            "Flush deferred for server {} (will retry with backoff): {}",
                            sid,
                            failure.error
                        );
                    }
                }
                Ok(Err(failure)) => {
                    lsp_warn!(
                        "LSP-BROADCAST",
                        "Flush failed for server {} (waiting for replacement server): {}",
                        sid,
                        failure.error
                    );
                }
                Err(_) => {
                    retryable_failure = true;
                    lsp_warn!(
                        "LSP-BROADCAST",
                        "Timeout flushing changes for server {} (5s)",
                        sid
                    );
                }
            }
        }
        if !retryable_failure {
            // No registered server, or only terminal server instances, means
            // there is nothing useful to retry. A newly started server gets
            // the current full document through didOpen.
            if !any_synced {
                return Ok(None);
            }

            let mut sent = self.last_sent_versions.lock().await;
            sent.insert(uri.clone(), version);
            drop(sent);

            if any_sent {
                // Re-stamp last_local_edit so unversioned-diagnostics settle
                // timer measures from flush, not from queue time.
                self.last_local_edit
                    .lock()
                    .await
                    .insert(uri.clone(), std::time::Instant::now());
            }

            return Ok(Some((text_string, version)));
        }

        // At least one live server may still be able to receive the update.
        // Re-arm with backoff unless a newer edit superseded it while we were
        // sending; the newer edit already owns the normal debounce timer.
        {
            let mut debouncer = debouncer_arc.lock().await;
            if debouncer.pending.is_none() {
                debouncer.pending = Some(super::PendingChange { text, version });
                self.restart_retry_timer(&mut debouncer, uri.clone());
            }
        }
        Err(anyhow!(
            "didChange flush incomplete for {} (queued for retry)",
            uri.as_str()
        ))
    }

    /// Sends didSave to the server group responsible for this document.
    pub async fn did_save_broadcast(
        &self,
        uri: Uri,
        language_id: &str,
        text: Option<String>,
    ) -> Result<()> {
        // Flush pending changes to ALL servers (not just primary)
        let _ = self
            .flush_pending_changes_broadcast(&uri, language_id)
            .await?;

        let server_ids = self.servers_for_document_uri(language_id, &uri);
        for sid in &server_ids {
            if let Some(server) = self
                .servers
                .get(sid.as_str())
                .map(|entry| entry.value().clone())
            {
                // Only servers that asked for saves get them, and the text
                // only if they asked for that too.
                let Some(include_text) = server.wants_save() else {
                    continue;
                };
                let params = DidSaveTextDocumentParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    text: text.clone().filter(|_| include_text),
                };
                if let Err(e) = notify_with_timeout(
                    &server,
                    "textDocument/didSave",
                    serde_json::to_value(params)?,
                )
                .await
                {
                    lsp_warn!("LSP-BROADCAST", "didSave failed for server {}: {}", sid, e);
                }
            }
        }
        Ok(())
    }

    /// Sends didClose to the server group responsible for this document.
    pub async fn did_close_broadcast(&self, uri: Uri, language_id: &str) -> Result<()> {
        let _ = self
            .flush_pending_changes_broadcast(&uri, language_id)
            .await?;

        let server_ids = self.servers_for_document_uri(language_id, &uri);
        for sid in &server_ids {
            if !self
                .server_documents
                .contains_key(&(sid.clone(), uri.clone()))
            {
                continue;
            }
            if let Some(server) = self
                .servers
                .get(sid.as_str())
                .map(|entry| entry.value().clone())
            {
                if !server.wants_open_close() {
                    continue;
                }
                let params = DidCloseTextDocumentParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                };
                if let Err(e) = notify_with_timeout(
                    &server,
                    "textDocument/didClose",
                    serde_json::to_value(params)?,
                )
                .await
                {
                    lsp_warn!("LSP-BROADCAST", "didClose failed for server {}: {}", sid, e);
                }
            }
        }

        // Clean up shared state
        let mut versions = self.document_versions.lock().await;
        versions.remove(&uri);
        drop(versions);
        self.last_sent_versions.lock().await.remove(&uri);
        self.forget_diagnostic_versions(&uri).await;
        self.change_debouncers.remove(&uri);
        self.flush_gates.remove(&uri);
        self.server_documents.retain(|(_, u), _| u != &uri);
        self.last_local_edit.lock().await.remove(&uri);
        self.deferred_diagnostics
            .lock()
            .await
            .retain(|(pending_uri, _), _| pending_uri != &uri);

        Ok(())
    }

    /// Hands a server-initiated workspace edit to the editor and waits for
    /// its real outcome: whether it was applied, and why not.
    async fn queue_workspace_edit(
        &self,
        edit: lsp_types::WorkspaceEdit,
    ) -> std::result::Result<lsp_types::ApplyWorkspaceEditResponse, protocol::ResponseError> {
        lsp_info!(
            "LSP-WORKSPACE",
            "Queuing workspace edit with {} document changes",
            edit.document_changes
                .as_ref()
                .map(|changes| match changes {
                    lsp_types::DocumentChanges::Edits(edits) => edits.len(),
                    lsp_types::DocumentChanges::Operations(ops) => ops.len(),
                })
                .unwrap_or_else(|| edit.changes.as_ref().map(|c| c.len()).unwrap_or(0))
        );

        let internal_error = |message: String| protocol::ResponseError {
            code: -32603,
            message,
            data: None,
        };
        let (reply, outcome) = tokio::sync::oneshot::channel();
        self.workspace_edit_tx
            .send(super::PendingWorkspaceEdit { edit, reply })
            .await
            .map_err(|e| {
                lsp_error!(
                    "LSP-SERVER-REQUEST",
                    "Failed to queue workspace edit: {}",
                    e
                );
                internal_error(format!("Failed to queue edit: {}", e))
            })?;
        outcome
            .await
            .map_err(|_| internal_error("The editor dropped the edit".to_string()))
    }

    async fn reply_to_server(&self, server_id: &str, message: JsonRpcMessage) {
        let Some(server) = self.server_handle(server_id) else {
            return;
        };
        if let Err(e) = server.send_response(message).await {
            lsp_error!(
                "LSP-SERVER-REQUEST",
                "Failed to send response to {}: {}",
                server_id,
                e
            );
        }
    }

    /// Handles incoming requests from language servers that expect a response
    async fn handle_server_request(&self, server_id: &str, request: JsonRpcMessage) {
        let method = request.method.as_deref().unwrap_or("");
        let request_id = request.id.clone();

        lsp_info!(
            "LSP-SERVER-REQUEST",
            "Received request from server: {} | ID: {:?}",
            method,
            request_id
        );

        match method {
            "workspace/applyEdit" => {
                let Some(params) = request.params else {
                    return;
                };
                let reply =
                    match serde_json::from_value::<lsp_types::ApplyWorkspaceEditParams>(params) {
                        Ok(apply_params) => self.queue_workspace_edit(apply_params.edit).await,
                        Err(e) => {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to parse workspace/applyEdit params: {}",
                                e
                            );
                            Err(protocol::ResponseError {
                                code: -32700, // Parse error
                                message: format!("Failed to parse parameters: {}", e),
                                data: None,
                            })
                        }
                    };
                let Some(id) = request_id else {
                    return;
                };
                let message = match reply.and_then(|response| {
                    serde_json::to_value(response).map_err(|e| protocol::ResponseError {
                        code: -32603, // Internal error
                        message: format!("Failed to serialize response: {}", e),
                        data: None,
                    })
                }) {
                    Ok(value) => JsonRpcMessage::response(id, value),
                    Err(error) => JsonRpcMessage::error_response(id, error),
                };
                self.reply_to_server(server_id, message).await;
            }
            "client/registerCapability" => {
                // Server wants to dynamically register capabilities
                if let Some(params) = request.params {
                    match serde_json::from_value::<lsp_types::RegistrationParams>(params) {
                        Ok(reg_params) => {
                            // Update cached capability flags for each registration
                            if let Some(server) = self
                                .servers
                                .get(server_id)
                                .map(|entry| entry.value().clone())
                            {
                                for reg in &reg_params.registrations {
                                    lsp_info!(
                                        "LSP-SERVER-REQUEST",
                                        "Dynamic registration: {} (id: {})",
                                        reg.method,
                                        reg.id
                                    );
                                    server.set_capability_by_method(&reg.method, true);
                                    if reg.method == "workspace/didChangeWatchedFiles" {
                                        if let Some(registration) =
                                            super::watchers::parse_registration(
                                                &reg.id,
                                                reg.register_options.as_ref(),
                                            )
                                        {
                                            self.register_file_watchers(server_id, registration);
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            lsp_warn!(
                                "LSP-SERVER-REQUEST",
                                "Failed to parse client/registerCapability params: {}",
                                e
                            );
                        }
                    }
                }

                // Always acknowledge success
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let response_msg = JsonRpcMessage::response(id, serde_json::Value::Null);
                        if let Err(e) = server.send_response(response_msg).await {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to send client/registerCapability response: {}",
                                e
                            );
                        }
                    }
                }
            }
            "client/unregisterCapability" => {
                // Server wants to dynamically unregister capabilities
                if let Some(params) = request.params {
                    match serde_json::from_value::<lsp_types::UnregistrationParams>(params) {
                        Ok(unreg_params) => {
                            if let Some(server) = self
                                .servers
                                .get(server_id)
                                .map(|entry| entry.value().clone())
                            {
                                for unreg in &unreg_params.unregisterations {
                                    lsp_info!(
                                        "LSP-SERVER-REQUEST",
                                        "Dynamic unregistration: {} (id: {})",
                                        unreg.method,
                                        unreg.id
                                    );
                                    server.set_capability_by_method(&unreg.method, false);
                                    if unreg.method == "workspace/didChangeWatchedFiles" {
                                        self.unregister_file_watchers(server_id, &unreg.id);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            lsp_warn!(
                                "LSP-SERVER-REQUEST",
                                "Failed to parse client/unregisterCapability params: {}",
                                e
                            );
                        }
                    }
                }

                // Always acknowledge success
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let response_msg = JsonRpcMessage::response(id, serde_json::Value::Null);
                        if let Err(e) = server.send_response(response_msg).await {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to send client/unregisterCapability response: {}",
                                e
                            );
                        }
                    }
                }
            }
            "workspace/configuration" => {
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let root = self.server_roots.get(server_id).map(|root| root.clone());
                        let settings = root.and_then(|root| {
                            super::server::workspace_settings_for_root(server.language(), &root)
                        });
                        let response_array = workspace_configuration_values(
                            settings.as_ref(),
                            request.params.as_ref(),
                        );
                        let response_msg =
                            JsonRpcMessage::response(id, serde_json::Value::Array(response_array));
                        if let Err(e) = server.send_response(response_msg).await {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to send workspace/configuration response: {}",
                                e
                            );
                        }
                    }
                }
            }
            "window/showMessageRequest" => {
                // The server wants the user to pick an action. Queue it for
                // the editor (it answers via `reply_message_request`); a
                // request without actions is just a message and is answered
                // right away so the server is never left waiting.
                let params = request.params.clone().and_then(|p| {
                    serde_json::from_value::<lsp_types::ShowMessageRequestParams>(p).ok()
                });
                match (params, request_id) {
                    (Some(params), Some(id)) => {
                        let actions: Vec<String> = params
                            .actions
                            .unwrap_or_default()
                            .into_iter()
                            .map(|action| action.title)
                            .collect();
                        let severity = super::messages::MessageSeverity::from_lsp(params.typ);
                        let pending = super::messages::MessageRequest {
                            server_id: server_id.to_string(),
                            id: id.clone(),
                            severity,
                            message: params.message,
                            actions,
                        };
                        if pending.actions.is_empty() {
                            self.queue_server_message(super::messages::ServerMessage::Notice {
                                server_id: server_id.to_string(),
                                severity,
                                message: pending.message.clone(),
                            });
                            self.reply_message_request(&pending, None).await;
                        } else {
                            self.queue_server_message(super::messages::ServerMessage::Request(
                                pending,
                            ));
                        }
                    }
                    (None, Some(id)) => {
                        // Unparsable: dismiss so the server does not hang.
                        if let Some(server) = self
                            .servers
                            .get(server_id)
                            .map(|entry| entry.value().clone())
                        {
                            let _ = server
                                .send_response(JsonRpcMessage::response(
                                    id,
                                    serde_json::Value::Null,
                                ))
                                .await;
                        }
                    }
                    _ => {}
                }
            }
            "workspace/codeLens/refresh" => {
                self.code_lens_refresh
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let _ = server
                            .send_response(JsonRpcMessage::response(id, serde_json::Value::Null))
                            .await;
                    }
                }
            }
            "window/workDoneProgress/create" => {
                // Server wants to create a progress token — acknowledge with success
                // Responding with an error crashes some LSP servers (e.g. typescript-language-server)
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let response_msg = JsonRpcMessage::response(id, serde_json::Value::Null);
                        if let Err(e) = server.send_response(response_msg).await {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to send workDoneProgress/create response: {}",
                                e
                            );
                        }
                    }
                }
            }
            _ => {
                lsp_warn!(
                    "LSP-SERVER-REQUEST",
                    "Unsupported server request: {}",
                    method
                );

                // Send "method not found" error response
                if let Some(id) = request_id {
                    if let Some(server) = self
                        .servers
                        .get(server_id)
                        .map(|entry| entry.value().clone())
                    {
                        let error_response = protocol::ResponseError {
                            code: -32601, // Method not found
                            message: format!("Method not supported: {}", method),
                            data: None,
                        };

                        let response_msg = JsonRpcMessage::error_response(id, error_response);

                        if let Err(e) = server.send_response(response_msg).await {
                            lsp_error!(
                                "LSP-SERVER-REQUEST",
                                "Failed to send error response: {}",
                                e
                            );
                        }
                    }
                }
            }
        }
    }

    /// Handles incoming notifications and requests from language servers
    /// `server_id` is the DashMap key: language_id for primaries, "language_id:companion_id" for companions
    pub async fn handle_notification(&self, server_id: &str, message: JsonRpcMessage) {
        // Check if this is a request from the server (needs a response)
        if message.is_request() {
            self.handle_server_request(server_id, message).await;
            return;
        }

        // Handle notifications (no response needed)
        if let Some(method) = &message.method {
            match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    if let Some(params) = message.params {
                        // Clone params for error message before moving
                        let params_clone = params.clone();
                        match serde_json::from_value::<PublishDiagnosticsParams>(params) {
                            Ok(diag_params) => {
                                self.set_diagnostics(
                                    diag_params.uri,
                                    server_id,
                                    diag_params.diagnostics,
                                    diag_params.version,
                                )
                                .await;
                            }
                            Err(e) => {
                                // ERROR: Failed to parse publishDiagnostics - this is critical for user feedback
                                lsp_error!(
                                    &format!("LSP:{}", server_id),
                                    "Failed to parse publishDiagnostics notification: {}",
                                    e
                                );
                                // Show params preview for debugging
                                let params_str = format!("{:?}", params_clone);
                                let preview = if params_str.len() > 500 {
                                    format!(
                                        "{}...",
                                        crate::unicode::truncate_bytes(&params_str, 500)
                                    )
                                } else {
                                    params_str
                                };
                                lsp_error!(
                                    &format!("LSP:{}", server_id),
                                    "Malformed diagnostics params: {}",
                                    preview
                                );
                            }
                        }
                    }
                }
                "window/showMessage" => {
                    if let Some(params) = message.params {
                        if let Ok(msg_params) =
                            serde_json::from_value::<lsp_types::ShowMessageParams>(params)
                        {
                            let severity =
                                super::messages::MessageSeverity::from_lsp(msg_params.typ);
                            let log_level = match severity {
                                super::messages::MessageSeverity::Error => {
                                    crate::lsp::logger::LogLevel::Error
                                }
                                super::messages::MessageSeverity::Warning => {
                                    crate::lsp::logger::LogLevel::Warning
                                }
                                _ => crate::lsp::logger::LogLevel::Info,
                            };
                            crate::lsp::logger::log_message(
                                log_level,
                                &format!("LSP:{server_id}:showMessage"),
                                &msg_params.message,
                            );
                            self.queue_server_message(super::messages::ServerMessage::Notice {
                                server_id: server_id.to_string(),
                                severity,
                                message: msg_params.message,
                            });
                        }
                    }
                }
                "window/logMessage" => {
                    if let Some(params) = message.params {
                        if let Ok(log_params) =
                            serde_json::from_value::<lsp_types::LogMessageParams>(params)
                        {
                            // Only log if OVIM_LSP_DEBUG is set
                            let log_level = match log_params.typ {
                                lsp_types::MessageType::ERROR => {
                                    crate::lsp::logger::LogLevel::Error
                                }
                                lsp_types::MessageType::WARNING => {
                                    crate::lsp::logger::LogLevel::Warning
                                }
                                lsp_types::MessageType::INFO => crate::lsp::logger::LogLevel::Info,
                                _ => crate::lsp::logger::LogLevel::Debug,
                            };
                            let prefix = match log_params.typ {
                                lsp_types::MessageType::ERROR => "ERROR",
                                lsp_types::MessageType::WARNING => "WARN",
                                lsp_types::MessageType::INFO => "INFO",
                                lsp_types::MessageType::LOG => "LOG",
                                _ => "UNKNOWN",
                            };
                            crate::lsp::logger::log_message(
                                log_level,
                                &format!("LSP:{}:{}", server_id, prefix),
                                &log_params.message,
                            );
                        }
                    }
                }
                "$/progress" => {
                    // Progress notifications from LSP server (e.g., jdtls indexing)
                    // These provide real-time feedback about long-running operations
                    if let Some(params) = &message.params {
                        // Try to parse as ProgressParams
                        if let Ok(progress) =
                            serde_json::from_value::<lsp_types::ProgressParams>(params.clone())
                        {
                            // Extract meaningful message from progress
                            let message_opt = match &progress.value {
                                lsp_types::ProgressParamsValue::WorkDone(work_done) => {
                                    match work_done {
                                        lsp_types::WorkDoneProgress::Begin(begin) => {
                                            Some(format!("{}: {}", server_id, begin.title,))
                                        }
                                        lsp_types::WorkDoneProgress::Report(report) => {
                                            if let Some(msg) = &report.message {
                                                Some(format!("{}: {}", server_id, msg))
                                            } else {
                                                report.percentage.map(|percentage| {
                                                    format!("{}: {}%", server_id, percentage)
                                                })
                                            }
                                        }
                                        lsp_types::WorkDoneProgress::End(end) => {
                                            if let Some(msg) = &end.message {
                                                Some(format!("{}: {}", server_id, msg))
                                            } else {
                                                Some(format!("{}: Complete", server_id))
                                            }
                                        }
                                    }
                                }
                            };

                            // Store and log progress messages for UI display
                            if let Some(message) = message_opt {
                                lsp_info!("Progress", "{}", message);
                                // Store latest progress message (will be cleared on End)
                                let mut current_progress = self.current_progress.lock().await;
                                let key = (server_id.to_string(), progress.token.clone());
                                match &progress.value {
                                    lsp_types::ProgressParamsValue::WorkDone(
                                        lsp_types::WorkDoneProgress::End(_),
                                    ) => {
                                        current_progress.remove(&key);
                                    }
                                    _ => {
                                        current_progress.insert(key, message);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {
                    // Silently ignore unknown notifications
                    lsp_debug!(
                        &format!("LSP:{}", server_id),
                        "Unknown notification: {}",
                        method
                    );
                }
            }
        }
    }

    /// Processes pending notifications from language servers
    /// Should be called regularly from the main event loop
    pub async fn process_notifications(self: &Arc<Self>) -> usize {
        // A producer can immediately start filling the next batch. Sorting
        // overflow and handling messages both happen outside the lock.
        let batch = std::mem::take(&mut *self.notifications.lock().await);
        let notifications = batch.into_ordered();

        let count = notifications.len();
        for notification in notifications {
            if notification.message.is_request() {
                let manager = Arc::clone(self);
                tokio::spawn(async move {
                    manager
                        .handle_server_request(&notification.server_id, notification.message)
                        .await;
                });
            } else {
                self.handle_notification(&notification.server_id, notification.message)
                    .await;
            }
        }

        count
    }

    /// Processes pending flush requests from debounce timers
    /// Should be called regularly from the main event loop
    /// Returns the number of flush requests processed
    pub async fn process_flush_requests(self: &Arc<Self>) -> usize {
        let mut rx_opt = self.flush_rx.lock().await;
        let mut uris = Vec::new();
        if let Some(rx) = rx_opt.as_mut() {
            // Process all pending flush requests (non-blocking)
            while let Ok(uri) = rx.try_recv() {
                uris.push(uri);
            }
        }
        drop(rx_opt);

        let count = uris.len();
        for uri in uris {
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                manager.process_flush_request(uri).await;
            });
        }

        count
    }

    async fn process_flush_request(self: Arc<Self>, uri: Uri) {
        // Clone the Arc out of the DashMap so we release the shard read-lock
        // before awaiting the debouncer mutex. This avoids the old try_lock()
        // fallback that silently degraded to single-server flush (OV-00149).
        let debouncer_arc = self
            .change_debouncers
            .get(&uri)
            .map(|entry| entry.value().clone());

        if let Some(debouncer_arc) = debouncer_arc {
            // DashMap shard released — safe to await.
            let language_id = {
                let debouncer = debouncer_arc.lock().await;
                debouncer.language_id.clone()
            };
            if let Err(e) = self
                .flush_pending_changes_broadcast(&uri, &language_id)
                .await
                .map(|_| ())
            {
                lsp_error!(
                    "Debounce",
                    "Error flushing changes for {}: {}",
                    uri.as_str(),
                    e
                );
            }
        } else if let Err(e) = self.flush_pending_changes(&uri).await {
            // Debouncer already removed (e.g., did_close raced) — single flush.
            lsp_error!(
                "Debounce",
                "Error flushing changes for {}: {}",
                uri.as_str(),
                e
            );
        }
    }

    /// Polls for pending workspace edits that need to be applied by the Editor
    /// Returns a Vec of workspace edits that should be applied (in order)
    /// This is called from the main event loop which has access to the Editor
    pub async fn poll_pending_workspace_edits(&self) -> Vec<super::PendingWorkspaceEdit> {
        let mut rx = self.workspace_edit_rx.lock().await;
        let mut edits = Vec::new();

        // Drain all pending workspace edits (non-blocking)
        while let Ok(edit) = rx.try_recv() {
            edits.push(edit);
        }

        edits
    }

    /// Starts a background task to listen for notifications and requests from a language server.
    /// `server_id` is the DashMap key: language_id for primaries, "language_id:companion_id" for companions.
    ///
    /// Server-initiated requests are answered from this task, never queued
    /// behind the editor loop: it can be parked for minutes (`:terminal`,
    /// `:!cmd`) and a server waiting for its `workspace/configuration` answer
    /// would stall meanwhile. Notifications are batched until the next tick.
    pub async fn start_notification_listener(self: &Arc<Self>, server_id: String) {
        let Some(server) = self.server_handle(&server_id) else {
            return;
        };
        let sid = server_id.clone();
        let manager = Arc::downgrade(self);

        let handle = tokio::spawn(async move {
            while let Some(msg) = server.receive().await {
                let Some(manager) = manager.upgrade() else {
                    break;
                };
                if msg.is_request() {
                    let sid = sid.clone();
                    tokio::spawn(async move {
                        manager.handle_server_request(&sid, msg).await;
                    });
                    continue;
                }
                if !msg.is_notification() {
                    continue;
                }
                let notification = LspNotification {
                    server_id: sid.clone(),
                    message: msg,
                };

                if !manager.notifications.lock().await.push(notification) {
                    let count = manager
                        .dropped_notifications
                        .fetch_add(1, Ordering::Relaxed);
                    if count.is_multiple_of(100) {
                        lsp_error!(
                            "Listener",
                            "Notification queue full, dropped {} notifications so far",
                            count + 1
                        );
                    }
                }
            }
        });

        // Store the handle so we can abort it on server stop
        self.listener_handles.insert(server_id, handle);
    }
}

/// Keep the first messages in order, then only the latest update per subject.
/// The queue and its overflow must be drained together. Otherwise a new clear
/// can slip into a freed queue slot and run before an older overflow error.
#[derive(Default)]
pub(super) struct NotificationBatch {
    queued: Vec<LspNotification>,
    overflow: std::collections::HashMap<super::OverflowKey, (usize, LspNotification)>,
    sequence: usize,
}

impl NotificationBatch {
    const CAPACITY: usize = 1000;

    fn push(&mut self, notification: LspNotification) -> bool {
        if self.queued.len() < Self::CAPACITY {
            self.queued.push(notification);
        } else if let Some(key) = overflow_key(&notification) {
            self.sequence += 1;
            self.overflow.insert(key, (self.sequence, notification));
        } else {
            return false;
        }
        true
    }

    fn into_ordered(mut self) -> Vec<LspNotification> {
        let mut overflow: Vec<_> = self.overflow.into_values().collect();
        overflow.sort_unstable_by_key(|(sequence, _)| *sequence);
        self.queued
            .extend(overflow.into_iter().map(|(_, message)| message));
        self.queued
    }
}

/// What a notification that found the queue full is kept under: (server,
/// method, subject). A newer notification with the same key replaces it, so
/// only the latest diagnostics of a document or progress of a token survive.
/// `None` for the notifications that are simply dropped.
fn overflow_key(notification: &LspNotification) -> Option<super::OverflowKey> {
    let method = notification.message.method.as_deref()?;
    let params = notification.message.params.as_ref()?;
    let subject = match method {
        "textDocument/publishDiagnostics" => params.get("uri")?.as_str()?.to_string(),
        "$/progress" => params.get("token")?.to_string(),
        "window/showMessage" => params.to_string(),
        _ => return None,
    };
    Some((notification.server_id.clone(), method.to_string(), subject))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::protocol::RequestId;
    use std::str::FromStr;

    fn progress_notification(token: serde_json::Value, value: serde_json::Value) -> JsonRpcMessage {
        JsonRpcMessage::notification(
            "$/progress".to_string(),
            serde_json::json!({ "token": token, "value": value }),
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_end_only_clears_its_own_token() {
        let manager = LspManager::new();

        manager
            .handle_notification(
                "java",
                progress_notification(
                    serde_json::json!("index"),
                    serde_json::json!({ "kind": "begin", "title": "Indexing" }),
                ),
            )
            .await;
        manager
            .handle_notification(
                "java",
                progress_notification(
                    serde_json::json!(2),
                    serde_json::json!({ "kind": "begin", "title": "Building" }),
                ),
            )
            .await;

        assert_eq!(manager.current_progress.lock().await.len(), 2);

        manager
            .handle_notification(
                "java",
                progress_notification(
                    serde_json::json!("index"),
                    serde_json::json!({ "kind": "end" }),
                ),
            )
            .await;

        let progress = manager.current_progress.lock().await;
        assert_eq!(progress.len(), 1);
        assert_eq!(
            progress.get(&("java".to_string(), lsp_types::ProgressToken::Number(2))),
            Some(&"java: Building".to_string())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn process_notifications_does_not_block_on_server_requests() {
        let manager = Arc::new(LspManager::new());

        for _ in 0..100 {
            let (reply, _outcome) = tokio::sync::oneshot::channel();
            manager
                .workspace_edit_tx
                .try_send(crate::lsp::PendingWorkspaceEdit {
                    edit: lsp_types::WorkspaceEdit::default(),
                    reply,
                })
                .unwrap_or_else(|_| panic!("fill workspace edit queue"));
        }

        let request = JsonRpcMessage::request(
            RequestId::Number(1),
            "workspace/applyEdit".to_string(),
            serde_json::to_value(lsp_types::ApplyWorkspaceEditParams {
                label: None,
                edit: lsp_types::WorkspaceEdit::default(),
            })
            .unwrap(),
        );

        assert!(manager.notifications.lock().await.push(LspNotification {
            server_id: "java".to_string(),
            message: request,
        }));

        let processed =
            tokio::time::timeout(Duration::from_millis(100), manager.process_notifications())
                .await
                .expect("notification pump should stay non-blocking");

        assert_eq!(processed, 1);

        let mut workspace_rx = manager.workspace_edit_rx.lock().await;
        let _ = workspace_rx.try_recv();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn process_flush_requests_does_not_wait_for_debouncer_lock() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-flush.rs").expect("uri");
        let debouncer = Arc::new(Mutex::new(ChangeDebouncer::new("rust".to_string())));
        manager
            .change_debouncers
            .insert(uri.clone(), debouncer.clone());

        let debouncer_guard = debouncer.lock().await;
        manager
            .flush_tx
            .send(uri)
            .await
            .expect("queue flush request");

        let processed =
            tokio::time::timeout(Duration::from_millis(100), manager.process_flush_requests())
                .await
                .expect("flush pump should stay non-blocking");

        assert_eq!(processed, 1);

        drop(debouncer_guard);
    }

    /// Verifies that the debouncer updates old_text when the caller provides
    /// a fresh baseline (e.g., after undo). Previously, old_text was only
    /// set when None, causing stale baselines after undo.
    /// OV-00326: coalescing keeps the latest text/version, and a flush must
    /// never remove the debouncer map entry — `did_change()` may already
    /// hold a clone of the Arc, and removing the entry orphaned edits
    /// queued concurrently with the flush (their timer then flushed
    /// nothing and the change was silently lost).
    #[tokio::test(flavor = "current_thread")]
    async fn flush_keeps_debouncer_entry_without_retrying_absent_servers() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-orphan-test.rs").expect("uri");

        manager
            .did_change(uri.clone(), "rust", Arc::from("v1\n"), None)
            .await
            .unwrap();
        manager
            .did_change(uri.clone(), "rust", Arc::from("v2\n"), None)
            .await
            .unwrap();

        {
            let entry = manager.change_debouncers.get(&uri).unwrap();
            let debouncer = entry.lock().await;
            let pending = debouncer.pending.as_ref().expect("pending change");
            assert_eq!(&*pending.text, "v2\n");
            assert_eq!(pending.version, 2);
        }

        // Flush with no servers registered: a future server will receive the
        // current full document through didOpen, so retrying this payload
        // would only create a tight timer loop.
        let result = manager.flush_pending_changes_broadcast(&uri, "rust").await;
        assert!(
            matches!(result, Ok(None)),
            "an absent server is not a retryable delivery target: {result:?}"
        );

        // The entry must survive the flush attempt...
        assert!(
            manager.change_debouncers.contains_key(&uri),
            "flush must not remove the debouncer entry (orphaned-edit race, OV-00326)"
        );
        // ...but the stale pending payload must not be re-armed forever.
        {
            let entry = manager.change_debouncers.get(&uri).unwrap();
            let debouncer = entry.lock().await;
            assert!(
                debouncer.pending.is_none(),
                "no-server flush must await didOpen instead of self-scheduling"
            );
        }
        // last_sent must NOT claim the undelivered version.
        assert_eq!(manager.get_last_sent_version(&uri).await, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn flush_does_not_retry_a_failed_server_transport() {
        let manager = Arc::new(LspManager::new());
        let server = super::super::server::LanguageServer::spawn(
            "rust",
            "sh",
            vec!["-c".to_string(), "sleep 0.3; exit 0".to_string()],
        )
        .await
        .expect("spawn short-lived server");

        for _ in 0..200 {
            if matches!(
                server.state().await,
                super::super::server::ServerState::Failed { .. }
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(matches!(
            server.state().await,
            super::super::server::ServerState::Failed { .. }
        ));

        manager.servers.insert("rust".to_string(), server);
        manager
            .language_server_index
            .insert("rust".to_string(), vec!["rust".to_string()]);

        let uri = Uri::from_str("file:///tmp/ovim-dead-server.rs").expect("uri");
        manager
            .did_change(uri.clone(), "rust", Arc::from("fn main() {}\n"), None)
            .await
            .expect("queue edit");

        let result = manager.flush_pending_changes_broadcast(&uri, "rust").await;
        assert!(
            matches!(result, Ok(None)),
            "a failed server is terminal for this payload: {result:?}"
        );

        let entry = manager.change_debouncers.get(&uri).expect("debouncer");
        let debouncer = entry.lock().await;
        assert!(debouncer.pending.is_none());
        assert_eq!(debouncer.retry_attempts, 0);
    }

    /// OV-00326: passing `old_text: None` declares the server-side content
    /// untrustworthy (external reload) — recorded per-server baselines must
    /// be dropped so the next flush sends a full-document update instead of
    /// an incremental diff against a baseline the server may not have.
    #[tokio::test(flavor = "current_thread")]
    async fn did_change_without_baseline_drops_server_documents() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-force-full.rs").expect("uri");
        let other_uri = Uri::from_str("file:///tmp/ovim-other.rs").expect("uri");

        manager.server_documents.insert(
            ("rust".to_string(), uri.clone()),
            ServerDocument {
                version: Some(1),
                text: Some(Arc::from("stale\n")),
            },
        );
        manager.server_documents.insert(
            ("rust".to_string(), other_uri.clone()),
            ServerDocument {
                version: Some(1),
                text: Some(Arc::from("keep\n")),
            },
        );

        manager
            .did_change(uri.clone(), "rust", Arc::from("fresh\n"), None)
            .await
            .unwrap();

        assert_eq!(
            manager
                .server_documents
                .get(&("rust".to_string(), uri.clone()))
                .map(|entry| entry.text.clone()),
            Some(None),
            "force-full resend must drop the recorded baseline but keep the document open"
        );
        assert_eq!(
            manager
                .server_documents
                .get(&("rust".to_string(), other_uri.clone()))
                .map(|entry| entry.text.clone()),
            Some(Some(Arc::from("keep\n"))),
            "baselines for other documents must be untouched"
        );
    }

    /// Applies one LSP TextDocumentContentChangeEvent to a mirror string the
    /// way a server would (UTF-16 positions, lines split on '\n').
    fn apply_content_change(mirror: &str, change: &serde_json::Value) -> String {
        let text = change["text"].as_str().expect("change text").to_string();
        let Some(range) = change.get("range").filter(|r| !r.is_null()) else {
            // Full-document sync
            return text;
        };
        let pos = |p: &serde_json::Value| -> (usize, u32) {
            (
                p["line"].as_u64().expect("line") as usize,
                p["character"].as_u64().expect("character") as u32,
            )
        };
        let (sl, sc) = pos(&range["start"]);
        let (el, ec) = pos(&range["end"]);
        let lines: Vec<&str> = mirror.split('\n').collect();
        let offset_of = |line: usize, utf16_col: u32| -> usize {
            let mut offset = 0;
            for l in lines.iter().take(line) {
                offset += l.len() + 1;
            }
            let line_text = lines.get(line).copied().unwrap_or("");
            let char_col = crate::lsp::position::utf16_to_char_col(line_text, utf16_col);
            offset
                + line_text
                    .chars()
                    .take(char_col)
                    .map(|c| c.len_utf8())
                    .sum::<usize>()
        };
        let start = offset_of(sl, sc).min(mirror.len());
        let end = offset_of(el, ec).min(mirror.len());
        format!("{}{}{}", &mirror[..start], text, &mirror[end..])
    }

    /// OV-00326 end-to-end: a server's copy of the document must track the
    /// editor exactly when incremental flushes interleave with new edits and
    /// with baselines the editor got wrong. The fake server records every
    /// frame ovim sends; replaying didOpen + the didChange stream must
    /// reproduce the final text, and versions must be strictly increasing.
    /// Under the old scheme, diffing against caller-supplied `old_text`
    /// (instead of what the server was actually sent) corrupted the mirror.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incremental_flush_stream_reconstructs_editor_content() {
        let dir = std::env::temp_dir().join(format!(
            "ovim-sync-capture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create capture dir");
        let capture = dir.join("frames.bin");
        let capture_str = capture.to_string_lossy().to_string();

        let manager = Arc::new(LspManager::new());
        let server = super::super::server::LanguageServer::spawn(
            "rust",
            "sh",
            // Keep the shell's stdout pipe open while `cat` consumes stdin.
            // `exec cat > file` closes the pipe immediately and correctly
            // marks the LSP transport failed before this test sends changes.
            vec!["-c".to_string(), format!("cat > '{}'", capture_str)],
        )
        .await
        .expect("spawn fake server");
        server.force_incremental_sync_for_test(true);
        manager.servers.insert("rust".to_string(), server);
        manager
            .language_server_index
            .insert("rust".to_string(), vec!["rust".to_string()]);

        let uri = Uri::from_str("file:///tmp/ovim-sync-capture.rs").expect("uri");
        let v0 = "fn compute(x: u32) -> u32 {\n    x * 2\n}\n";
        manager
            .did_open(uri.clone(), "rust", "rust", 1, v0.to_string())
            .await
            .expect("didOpen");

        // Edit 1: normal keystroke; editor supplies the correct baseline
        // (which the manager must ignore in favor of its own records).
        let v1 = "fn compute(x: u32) -> u32 {\n    x * 2 + 1\n}\n";
        manager
            .did_change(uri.clone(), "rust", Arc::from(v1), Some(Arc::from(v0)))
            .await
            .unwrap();
        manager
            .flush_pending_changes_broadcast(&uri, "rust")
            .await
            .expect("flush v1");

        // Edit 2: the editor's snapshot lags a flush (the OV-00326 race) and
        // it passes a STALE baseline. The server's copy must still converge.
        let v2 = "fn compute(x: u32) -> u32 {\n    x * \"oops\"\n}\n";
        manager
            .did_change(
                uri.clone(),
                "rust",
                Arc::from(v2),
                Some(Arc::from(v0)), // stale: server was already sent v1
            )
            .await
            .unwrap();
        manager
            .flush_pending_changes_broadcast(&uri, "rust")
            .await
            .expect("flush v2");

        // Edit 3: coalesced pair — only the latest needs to reach the server.
        let v3a = "fn compute(x: u32) -> u32 {\n    x * \"oops\"\n}\n\nfn main() {}\n";
        let v3 = "fn compute(x: u32) -> u32 {\n    x + 40\n}\n\nfn main() {}\n";
        manager
            .did_change(uri.clone(), "rust", Arc::from(v3a), Some(Arc::from(v2)))
            .await
            .unwrap();
        manager
            .did_change(uri.clone(), "rust", Arc::from(v3), Some(Arc::from(v3a)))
            .await
            .unwrap();
        manager
            .flush_pending_changes_broadcast(&uri, "rust")
            .await
            .expect("flush v3");

        // An edit undone within one debounce interval still advances the
        // version, so diagnostics published for the final text can be accepted.
        manager
            .did_change(uri.clone(), "rust", Arc::from(v3a), Some(Arc::from(v3)))
            .await
            .unwrap();
        manager
            .did_change(uri.clone(), "rust", Arc::from(v3), Some(Arc::from(v3a)))
            .await
            .unwrap();
        let (_, restored_version) = manager
            .flush_pending_changes_broadcast(&uri, "rust")
            .await
            .expect("flush restored text")
            .expect("restored text synced");

        // A partial broadcast retry must not send this version again.
        assert!(!manager
            .send_did_change_to_server(&uri, "rust", "rust", &Arc::from(v3), restored_version)
            .await
            .map_err(|failure| failure.error)
            .expect("retry already queued version"));

        // Wait for the fake server process to have received all frames:
        // 1 didOpen + 4 didChange.
        let mut frames: Vec<serde_json::Value> = Vec::new();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let Ok(raw) = std::fs::read(&capture) else {
                continue;
            };
            frames = parse_lsp_frames(&raw);
            if frames
                .iter()
                .filter(|f| {
                    matches!(
                        f["method"].as_str(),
                        Some("textDocument/didOpen") | Some("textDocument/didChange")
                    )
                })
                .count()
                >= 5
            {
                break;
            }
        }

        let mut mirror = String::new();
        let mut last_version = 0i64;
        let mut did_change_count = 0;
        for frame in &frames {
            match frame["method"].as_str() {
                Some("textDocument/didOpen") => {
                    mirror = frame["params"]["textDocument"]["text"]
                        .as_str()
                        .expect("didOpen text")
                        .to_string();
                }
                Some("textDocument/didChange") => {
                    did_change_count += 1;
                    let version = frame["params"]["textDocument"]["version"]
                        .as_i64()
                        .expect("version");
                    assert!(
                        version > last_version,
                        "didChange versions must be strictly increasing (got {} after {})",
                        version,
                        last_version
                    );
                    last_version = version;
                    for change in frame["params"]["contentChanges"]
                        .as_array()
                        .expect("contentChanges")
                    {
                        if version == i64::from(restored_version) {
                            assert_eq!(change["text"].as_str(), Some(""));
                            assert_eq!(change["range"]["start"], change["range"]["end"]);
                            assert!(change["range"].is_object());
                        }
                        mirror = apply_content_change(&mirror, change);
                    }
                }
                _ => {}
            }
        }

        assert_eq!(did_change_count, 4, "frames: {:#?}", frames);
        assert_eq!(last_version, i64::from(restored_version));
        assert_eq!(
            mirror, v3,
            "server-side reconstruction diverged from the editor's buffer"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Polls `future` once. `None` means it would have waited.
    fn poll_once<F: std::future::Future>(future: F) -> Option<F::Output> {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(output) => Some(output),
            std::task::Poll::Pending => None,
        }
    }

    /// OV-00333: a wedged-but-alive server (not reading stdin) must make
    /// notifications fail fast instead of parking the caller. Before the
    /// fix, `:w`/open/close on a stopped server froze the editor tick for
    /// as long as the server stayed wedged; a later bounded wait still cost
    /// the tick 100 ms per notification, which stacked up under typing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn notify_fails_fast_when_server_stops_reading() {
        // A server process that never reads stdin.
        let server = super::super::server::LanguageServer::spawn(
            "rust",
            "sh",
            vec!["-c".to_string(), "exec sleep 300".to_string()],
        )
        .await
        .expect("spawn wedged server");

        // Fill the OS pipe buffer so the writer task blocks, then keep
        // queueing until the outgoing queue reaches its limit. Every call
        // must finish on its first poll, full queue or not.
        let big = serde_json::json!({ "pad": "x".repeat(1024 * 1024) });
        let mut refused = None;
        for _ in 0..200 {
            let result = poll_once(server.notify("test/pad", big.clone()))
                .expect("notify must never wait for the writer task");
            if let Err(e) = result {
                refused = Some(e);
                break;
            }
        }
        let refused = refused.expect("queue limit must be reached");
        assert!(
            super::super::server::LanguageServer::is_queue_full_error(&refused),
            "expected a queue-full error, got: {refused}"
        );

        // Lifecycle notifications go through the same fast path.
        let result = poll_once(notify_with_deadline(
            &server,
            "textDocument/didSave",
            serde_json::json!({}),
            Duration::from_millis(100),
        ))
        .expect("didSave must never wait for the writer task");
        assert!(
            result.is_err(),
            "wedged server must produce an error, not a silent success"
        );

        // didChange classifies the refusal as retryable so the pending
        // change is re-armed instead of dropped.
        let manager = LspManager::new();
        let uri = Uri::from_str("file:///tmp/ovim-queue-full.rs").expect("uri");
        manager.servers.insert("rust".to_string(), server);
        manager.server_documents.insert(
            ("rust".to_string(), uri.clone()),
            ServerDocument {
                version: Some(1),
                text: Some(Arc::from("a\n")),
            },
        );
        let failure = manager
            .send_did_change_to_server(&uri, "rust", "rust", &Arc::from("ab\n"), 2)
            .await
            .expect_err("didChange must fail on a full queue");
        assert!(
            failure.retryable,
            "queue-full didChange must be retryable: {}",
            failure.error
        );
    }

    /// OV-00336 (scope narrowed per external review): with unsent local
    /// edits, a stale NON-EMPTY unversioned publication is dropped (it must
    /// not later masquerade as describing the newer document), while an
    /// EMPTY publication — possibly the server's only retraction — is
    /// deferred for post-flush re-evaluation instead of being lost.
    #[tokio::test(flavor = "current_thread")]
    async fn unsent_edits_drop_stale_sets_but_defer_clears() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-clear-defer.rs").expect("uri");

        // Unsent edits: version bumped, nothing flushed.
        manager
            .did_change(uri.clone(), "rust", Arc::from("v1\n"), None)
            .await
            .unwrap();

        let stale_diag = lsp_types::Diagnostic {
            range: lsp_types::Range::new(
                lsp_types::Position::new(0, 0),
                lsp_types::Position::new(0, 1),
            ),
            message: "stale".to_string(),
            ..Default::default()
        };
        manager
            .set_diagnostics(uri.clone(), "rust", vec![stale_diag], None)
            .await;
        assert!(
            manager.get_diagnostics(&uri).await.is_empty(),
            "stale non-empty publication must not be stored"
        );
        assert!(
            !manager
                .deferred_diagnostics
                .lock()
                .await
                .contains_key(&(uri.clone(), "rust".to_string())),
            "stale non-empty publication must not be deferred either"
        );

        manager
            .set_diagnostics(uri.clone(), "rust", Vec::new(), None)
            .await;
        assert!(
            manager
                .deferred_diagnostics
                .lock()
                .await
                .contains_key(&(uri.clone(), "rust".to_string())),
            "an empty publication (clear) must be deferred, not dropped"
        );
    }

    /// Splits raw captured bytes into parsed JSON-RPC message bodies.
    fn parse_lsp_frames(mut raw: &[u8]) -> Vec<serde_json::Value> {
        let mut frames = Vec::new();
        while let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4) {
            let headers = String::from_utf8_lossy(&raw[..header_end]);
            let Some(len) = headers
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
            else {
                break;
            };
            if raw.len() < header_end + len {
                break;
            }
            if let Ok(value) =
                serde_json::from_slice::<serde_json::Value>(&raw[header_end..header_end + len])
            {
                frames.push(value);
            }
            raw = &raw[header_end + len..];
        }
        frames
    }

    /// OV-00210: did_open's contains_key check and the subsequent insert
    /// must be atomic. If a previous caller has already populated
    /// document_versions for this URI, the second caller must return
    /// Ok(()) without attempting to send a duplicate didOpen and without
    /// looking up servers (which would panic in this test fixture).
    #[tokio::test(flavor = "current_thread")]
    async fn did_open_skips_when_uri_already_claimed() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-already-open.rs").expect("uri");

        // Pre-populate the claim and the server's copy to simulate a prior
        // didOpen of this document on this server.
        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 7);
        manager.server_documents.insert(
            ("rust".to_string(), uri.clone()),
            ServerDocument {
                version: Some(7),
                text: Some(Arc::from("x")),
            },
        );

        // Even though no server is registered, this must succeed because
        // the duplicate guard returns early before touching servers.
        let result = manager
            .did_open(uri.clone(), "rust", "rust", 1, "fn main() {}".to_string())
            .await;
        assert!(
            result.is_ok(),
            "second did_open should be a no-op, got {:?}",
            result
        );

        // Version must be unchanged (the second call must not overwrite).
        let versions = manager.document_versions.lock().await;
        assert_eq!(versions.get(&uri), Some(&7));
    }

    /// OV-00210: did_open_broadcast must guard against duplicate
    /// notifications the same way did_open does. Without the guard, two
    /// concurrent broadcasts would each fan out a didOpen to every server
    /// in the group — a protocol violation.
    #[tokio::test(flavor = "current_thread")]
    async fn did_open_broadcast_skips_when_uri_already_claimed() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-already-broadcast.rs").expect("uri");

        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 3);
        manager
            .language_server_index
            .insert("rust".to_string(), vec!["rust".to_string()]);
        manager.server_documents.insert(
            ("rust".to_string(), uri.clone()),
            ServerDocument {
                version: Some(3),
                text: Some(Arc::from("x")),
            },
        );

        // The group's only server already holds the document and is not
        // registered as running. Without the guard this would try to send a
        // second didOpen and fail; with it the broadcast is a no-op.
        let result = manager
            .did_open_broadcast(uri.clone(), "rust", 1, "fn main() {}".to_string())
            .await;
        assert!(
            result.is_ok(),
            "second did_open_broadcast should be a no-op, got {:?}",
            result
        );

        let versions = manager.document_versions.lock().await;
        assert_eq!(versions.get(&uri), Some(&3));
    }

    /// OV-00210: when did_open fails to find a server, it must NOT leave
    /// a stale entry in document_versions. Otherwise the next attempt
    /// (with a properly-registered server) would be silently skipped.
    #[tokio::test(flavor = "current_thread")]
    async fn did_open_rolls_back_claim_on_missing_server() {
        let manager = Arc::new(LspManager::new());
        let uri = Uri::from_str("file:///tmp/ovim-rollback.rs").expect("uri");

        let result = manager
            .did_open(
                uri.clone(),
                "no-such-language",
                "no-such-language",
                1,
                "x".to_string(),
            )
            .await;
        assert!(result.is_err(), "expected missing-server error");

        let versions = manager.document_versions.lock().await;
        assert!(
            !versions.contains_key(&uri),
            "claim must be rolled back on failure"
        );
    }
}

#[cfg(test)]
mod workspace_configuration_tests {
    use super::workspace_configuration_values;

    fn lua_host_settings() -> serde_json::Value {
        serde_json::json!({
            "Lua": {
                "runtime": { "version": "Lua 5.4" },
                "diagnostics": { "globals": ["vim", "ovim"] }
            }
        })
    }

    #[test]
    fn settings_project_onto_requested_sections() {
        let settings = lua_host_settings();
        let params = serde_json::json!({
            "items": [
                {"section": "Lua"},
                {"section": "Lua.diagnostics"},
                {"section": "unmanaged"}
            ]
        });
        let values = workspace_configuration_values(Some(&settings), Some(&params));

        assert_eq!(values[0]["runtime"]["version"], "Lua 5.4");
        assert_eq!(
            values[0]["diagnostics"]["globals"],
            serde_json::json!(["vim", "ovim"])
        );
        assert_eq!(values[1]["globals"], serde_json::json!(["vim", "ovim"]));
        assert!(values[2].is_null());
    }

    #[test]
    fn sectionless_items_receive_the_full_settings_tree() {
        let settings = lua_host_settings();
        let params = serde_json::json!({"items": [{}]});
        assert_eq!(
            workspace_configuration_values(Some(&settings), Some(&params)),
            vec![settings]
        );
    }

    #[test]
    fn servers_without_settings_retain_null_configuration_responses() {
        let params = serde_json::json!({"items": [{"section": "rust"}]});
        assert_eq!(
            workspace_configuration_values(None, Some(&params)),
            vec![serde_json::Value::Null]
        );
    }
}
