//! Console and command entry points: stdin to the running program, the
//! console panel's visibility and focus, jumping from a console line to its
//! source, and `:LspExec`.

use std::path::{Path, PathBuf};

use tokio::sync::oneshot;

use crate::editor::Editor;
use crate::launch::console::LineKind;
use crate::launch::lsp;
use crate::launch::stacktrace;

/// The server command behind `<Space>ti` and test watch.
const IMPACTED_TESTS: &str = "hyperion.runImpactedTests";
/// Marks the result of a watch save whose language server lacks
/// [`IMPACTED_TESTS`]. Its error value is the language id.
const WATCH_UNSUPPORTED: &str = "hyperion.runImpactedTests:watch-unsupported";

impl Editor {
    // ------------------------------------------------------------------
    // Entry points (called from keys and commands; never block)
    // ------------------------------------------------------------------

    /// `:RunInput <text>`: sends a line to the running program's stdin
    /// (`System.in`). Empty text sends an empty line.
    pub fn run_input(&mut self, text: &str) {
        let Some(job) = self.launch.job.as_mut() else {
            self.set_status_message("No program is running");
            return;
        };
        let run_id = job.run_id;
        let sent = job
            .proc
            .as_ref()
            .is_some_and(|p| p.accepts_stdin() && p.send_stdin(&format!("{text}\n")));
        if sent {
            self.log_console(run_id, LineKind::System, format!("» {text}"));
        } else {
            self.set_status_message(
                "The running program does not take input (only a Run or Debug of a main feeds stdin, not tests)",
            );
        }
    }

    /// `:RunEof`: closes the program's stdin (like Ctrl-D in a terminal).
    pub fn run_eof(&mut self) {
        let Some(job) = self.launch.job.as_mut() else {
            self.set_status_message("No program is running");
            return;
        };
        let run_id = job.run_id;
        let closed = job.proc.as_mut().is_some_and(|p| {
            let open = p.accepts_stdin();
            p.close_stdin();
            open
        });
        if closed {
            self.log_console(run_id, LineKind::System, "» (end of input)");
        } else {
            self.set_status_message("Input is already closed");
        }
    }

    /// `:LspExec <command> [json args]`: runs a `workspace/executeCommand`
    /// on the language server that owns the current file and reports the
    /// outcome (result in the status line, or a scratch buffer when long).
    pub fn lsp_execute_command(&mut self, command: &str, arguments: Vec<serde_json::Value>) {
        let Some(file) = self.buffer().file_path().map(PathBuf::from) else {
            self.set_status_message("Open a file first: the command runs on its language server");
            return;
        };
        let Some(language_id) = self.language_id_for_path(&file.to_string_lossy()) else {
            self.set_status_message(format!("No language server for {}", file.display()));
            return;
        };
        let Some(manager) = self.lsp_manager() else {
            self.set_status_message("LSP is not enabled");
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            self.set_status_message("Cannot run a server command: no async runtime available");
            return;
        }
        let (tx, rx) = oneshot::channel();
        let command = command.to_string();
        let name = command.clone();
        tokio::spawn(async move {
            let result =
                lsp::execute_for_document(manager, &language_id, &file, &command, arguments).await;
            let _ = tx.send((command, result));
        });
        self.launch.server_command = Some(rx);
        self.set_status_message(format!("Running {name}..."));
    }

    /// `:TestImpacted` (`<Space>ti`) and save-triggered continuous TDD (`:TestWatch`):
    /// runs impacted tests via standard capability-gated LSP `workspace/executeCommand`
    /// (`hyperion.runImpactedTests`). When `silent_if_unsupported` is true (save hook),
    /// non-supporting servers stay quiet so general-purpose editing is unaffected.
    pub fn run_impacted_tests(&mut self, silent_if_unsupported: bool) {
        let Some(file) = self.buffer().file_path().map(PathBuf::from) else {
            if !silent_if_unsupported {
                self.set_status_message("Open a file first to run impacted tests");
            }
            return;
        };
        let Some(language_id) = self.language_id_for_path(&file.to_string_lossy()) else {
            if !silent_if_unsupported {
                self.set_status_message(format!("No language server for {}", file.display()));
            }
            return;
        };
        let Some(manager) = self.lsp_manager() else {
            if !silent_if_unsupported {
                self.set_status_message("LSP is not enabled");
            }
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            if !silent_if_unsupported {
                self.set_status_message("Cannot run impacted tests: no async runtime available");
            }
            return;
        }
        let Some(uri) = crate::lsp::uri_from_file_path(&file) else {
            return;
        };
        let args = vec![serde_json::json!({ "uri": uri.as_str() })];
        let (tx, rx) = oneshot::channel();
        let command = if silent_if_unsupported {
            "hyperion.runImpactedTests:watch".to_string()
        } else {
            "hyperion.runImpactedTests".to_string()
        };
        tokio::spawn(async move {
            if silent_if_unsupported
                && lsp::provides_command(&manager, &language_id, &file, IMPACTED_TESTS).await
                    == Some(false)
            {
                let _ = tx.send((WATCH_UNSUPPORTED.to_string(), Err(language_id)));
                return;
            }
            let result =
                lsp::execute_for_document(manager, &language_id, &file, IMPACTED_TESTS, args).await;
            let _ = tx.send((command, result));
        });
        self.launch.server_command = Some(rx);
        if !silent_if_unsupported {
            self.set_status_message("Running impacted tests...");
        }
    }

    /// `:VerifyChange`: runs atomic proof-carrying verification (`hyperion.verifyChange`)
    /// when advertised by the active LSP, or falls back to summarizing active LSP
    /// diagnostics and the latest test run for general-purpose language servers.
    pub fn verify_current_change(&mut self) {
        let Some(file) = self.buffer().file_path().map(PathBuf::from) else {
            self.set_status_message("Open a file first to verify changes");
            return;
        };
        let Some(language_id) = self.language_id_for_path(&file.to_string_lossy()) else {
            self.set_status_message(self.format_local_verify_summary());
            return;
        };
        let Some(manager) = self.lsp_manager() else {
            self.set_status_message(self.format_local_verify_summary());
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            self.set_status_message(self.format_local_verify_summary());
            return;
        }
        let Some(uri) = crate::lsp::uri_from_file_path(&file) else {
            self.set_status_message(self.format_local_verify_summary());
            return;
        };
        let args = vec![serde_json::json!({
            "uri": uri.as_str(),
            "includeSecurity": true,
            "runTests": true,
        })];
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let result = lsp::execute_for_document(
                manager,
                &language_id,
                &file,
                "hyperion.verifyChange",
                args,
            )
            .await;
            let _ = tx.send(("hyperion.verifyChange".to_string(), result));
        });
        self.launch.server_command = Some(rx);
        self.set_status_message("Verifying change (diagnostics + security + impacted tests)...");
    }

    /// General-purpose fallback verification summary when the active LSP does not
    /// advertise `hyperion.verifyChange`.
    pub fn format_local_verify_summary(&self) -> String {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for diag in &self.lsp.state.current_file_diagnostics {
            match diag.severity {
                Some(lsp_types::DiagnosticSeverity::ERROR) => errors += 1,
                Some(lsp_types::DiagnosticSeverity::WARNING) => warnings += 1,
                _ => {}
            }
        }
        let test_part = match self.test_panel().latest() {
            Some(run) => match run.status {
                crate::editor::test_panel::TestRunStatus::Passed => {
                    format!(
                        " · tests passed{}",
                        run.summary
                            .as_deref()
                            .map(|s| format!(" ({s})"))
                            .unwrap_or_default()
                    )
                }
                crate::editor::test_panel::TestRunStatus::Failed => " · tests failed".to_string(),
                crate::editor::test_panel::TestRunStatus::Running => " · tests running".to_string(),
                crate::editor::test_panel::TestRunStatus::Cancelled => {
                    " · tests cancelled".to_string()
                }
            },
            None => String::new(),
        };
        let debug_part = if self.dap_manager().is_active() {
            let deadlocks = self.debug_state().deadlocks.len();
            if deadlocks > 0 {
                format!(" · {deadlocks} deadlock(s)")
            } else {
                " · debug active".to_string()
            }
        } else {
            String::new()
        };
        let ok = errors == 0
            && !matches!(
                self.test_panel().latest().map(|r| r.status),
                Some(crate::editor::test_panel::TestRunStatus::Failed)
            )
            && self.debug_state().deadlocks.is_empty();
        if ok {
            format!("✓ Verified · 0 errors · {warnings} warning(s){test_part}{debug_part}")
        } else {
            format!(
                "✗ Check failed · {errors} error(s) · {warnings} warning(s){test_part}{debug_part}"
            )
        }
    }

    /// `:ChangeSignature [inspect | rename=<name> return=<type> remove=<i,j> reorder=<i,j> add=<Type:name[=default]>]`:
    /// drives interactive cross-language Change Method Signature over standard LSP
    /// `workspace/executeCommand` (`hyperion.changeSignature`) + `workspace/applyEdit`.
    pub fn change_signature_command(&mut self, raw_args: &str) {
        let Some(file) = self.buffer().file_path().map(PathBuf::from) else {
            self.set_status_message("Open a file first to change a method signature");
            return;
        };
        let Some(uri) = crate::lsp::uri_from_file_path(&file) else {
            self.set_status_message("Invalid file path for Change Signature");
            return;
        };
        let cursor = self.buffer().cursor();
        let mut payload = match parse_change_signature_args(raw_args) {
            Ok(obj) => obj,
            Err(msg) => {
                self.set_status_message(msg);
                return;
            }
        };
        payload["uri"] = serde_json::json!(uri.as_str());
        payload["position"] = serde_json::json!({
            "line": cursor.line() as u32,
            "character": cursor.col().0 as u32,
        });
        self.lsp_execute_command("hyperion.changeSignature", vec![payload]);
    }

    pub(super) fn poll_server_command(&mut self) -> bool {
        let Some(rx) = self.launch.server_command.as_mut() else {
            return false;
        };
        let (command, result) = match rx.try_recv() {
            Ok(done) => done,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => {
                self.launch.server_command = None;
                return false;
            }
        };
        self.launch.server_command = None;
        let is_watch_impacted = command == "hyperion.runImpactedTests:watch";
        match result {
            Err(language_id) if command == WATCH_UNSUPPORTED => {
                self.note_test_watch_unsupported(&language_id);
            }
            Err(message) => {
                if command == "hyperion.verifyChange" {
                    // Graceful general-purpose fallback when LSP doesn't advertise hyperion.verifyChange.
                    self.set_status_message(self.format_local_verify_summary());
                } else if !is_watch_impacted {
                    self.set_status_message(format!("{command} failed: {message}"));
                }
            }
            Ok(value) => {
                if command == "hyperion.runImpactedTests" || is_watch_impacted {
                    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                    let source_file = self.buffer().file_path().map(PathBuf::from);
                    let elapsed_ms = value.get("elapsedMs").and_then(|v| v.as_u64()).unwrap_or(0);
                    let total = value.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
                    let passed = value.get("passed").and_then(|v| v.as_u64()).unwrap_or(0);
                    let failed = value.get("failed").and_then(|v| v.as_u64()).unwrap_or(0);

                    if total > 0 {
                        // A passing watch run stays out of the panel, unless
                        // the panel is open: it would keep showing the
                        // failure that this run just fixed.
                        if !is_watch_impacted || failed > 0 || self.is_test_panel_open() {
                            self.record_structured_test_run(
                                "impacted",
                                "hyperion.runImpactedTests".to_string(),
                                cwd,
                                source_file.as_deref(),
                                std::time::Duration::from_millis(elapsed_ms),
                                &value,
                            );
                        } else {
                            self.apply_inline_test_decorations_from_envelope(&value);
                        }
                        if failed == 0 {
                            self.set_status_message(format!(
                                "✓ Impacted tests: {passed}/{total} passed ({elapsed_ms}ms)"
                            ));
                        } else {
                            self.set_status_message(format!(
                                "✗ Impacted tests: {failed}/{total} failed ({elapsed_ms}ms)"
                            ));
                        }
                    } else if !is_watch_impacted {
                        let msg = value
                            .get("summary")
                            .and_then(|v| v.as_str())
                            .unwrap_or("No impacted tests discovered");
                        self.set_status_message(msg.to_string());
                    }
                    self.mark_dirty();
                    return true;
                }

                if command == "hyperion.verifyChange" {
                    if let Some(tests) = value.get("tests") {
                        self.apply_inline_test_decorations_from_envelope(tests);
                    }
                    let badge = value
                        .get("proofBadge")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| self.format_local_verify_summary());
                    let verified = value
                        .get("verified")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if !verified {
                        let pretty =
                            serde_json::to_string_pretty(&value).unwrap_or_else(|_| badge.clone());
                        self.open_scratch_buffer("VerifyChange", &pretty);
                    }
                    self.set_status_message(badge);
                    self.mark_dirty();
                    return true;
                }

                if command == "hyperion.changeSignature" {
                    if value
                        .get("inspected")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        let sig = value
                            .get("signature")
                            .and_then(|v| v.as_str())
                            .unwrap_or("<signature>");
                        let calls = value
                            .get("callSitesCount")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let sites = if calls == 1 { "site" } else { "sites" };
                        self.set_status_message(format!(
                            "Signature: {sig} · {calls} call {sites} · :ChangeSignature rename=... return=... remove=0 reorder=1,0 add=Type:name"
                        ));
                        return true;
                    }
                    if value
                        .get("applied")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        let new_sig = value
                            .get("newSignature")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let calls = value
                            .get("callSitesUpdated")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        // Only the new signature is shown, after the count:
                        // the message has one line, and a long signature is
                        // cut off at the right edge of the terminal.
                        let sites = if calls == 1 { "site" } else { "sites" };
                        self.set_status_message(format!(
                            "✓ Signature changed, {calls} call {sites} updated: {new_sig}"
                        ));
                        return true;
                    }
                }

                let compact = if value.is_null() {
                    String::new()
                } else {
                    value.to_string()
                };
                if compact.is_empty() {
                    self.set_status_message(format!("{command}: done"));
                } else if compact.len() <= 120 {
                    self.set_status_message(format!("{command}: {compact}"));
                } else {
                    let pretty = serde_json::to_string_pretty(&value).unwrap_or(compact);
                    self.open_scratch_buffer("LspExec", &pretty);
                    self.set_status_message(format!("{command}: result in the LspExec buffer"));
                }
            }
        }
        true
    }

    pub fn toggle_run_console(&mut self) {
        let console = &mut self.launch.console;
        console.open = !console.open;
        if !console.open && self.mode == crate::mode::Mode::RunConsole {
            self.mode = crate::mode::Mode::Normal;
        }
        if self.launch.console.open && self.launch.console.runs.is_empty() {
            self.set_status_message(
                "Run console. <Space>rr runs the code at the cursor, <Space>rd debugs it, <Space>rl reruns the last one",
            );
        }
        self.mark_dirty();
    }

    /// Hide output without stopping its process or discarding history.
    pub fn close_run_console(&mut self) {
        self.launch.console.open = false;
        if self.mode == crate::mode::Mode::RunConsole {
            self.mode = crate::mode::Mode::Normal;
        }
        self.mark_dirty();
    }

    /// Give the run console keyboard focus (scroll, jump, rerun, stop).
    pub fn focus_run_console(&mut self) {
        self.launch.console.open = true;
        let last = self
            .launch
            .console
            .viewed()
            .map(|r| r.lines.len().saturating_sub(1))
            .unwrap_or(0);
        self.launch.console.cursor = last;
        self.launch.console.scroll = 0;
        self.mode = crate::mode::Mode::RunConsole;
        self.mark_dirty();
    }

    pub fn clear_run_console(&mut self) {
        self.launch.console.clear_finished();
        self.mark_dirty();
    }

    /// Jump to the source location on a console line. Returns whether a
    /// location was opened.
    pub fn run_console_jump(&mut self, line_index: usize) -> bool {
        let Some(run) = self.launch.console.viewed() else {
            return false;
        };
        let Some(line) = run.lines.get(line_index) else {
            return false;
        };
        let Some(location) = line.location.clone() else {
            self.set_status_message("No source location on this line");
            return false;
        };
        let (cwd, roots) = (run.cwd.clone(), run.source_roots.clone());
        match stacktrace::resolve_location(&location, &cwd, &roots) {
            Some((path, line, col)) => {
                self.open_location(&path, line, col);
                true
            }
            None => {
                if let stacktrace::ConsoleLocation::Frame {
                    class, file, line, ..
                } = &location
                {
                    // Not in the workspace: libraries, other modules, the JDK.
                    // Ask the language server that indexes them.
                    if self.lookup_frame_via_lsp(class, file, *line) {
                        self.set_status_message(format!("Looking up {class}..."));
                        return true;
                    }
                }
                let what = match &location {
                    stacktrace::ConsoleLocation::Frame { class, file, .. } => {
                        format!("{class} ({file})")
                    }
                    stacktrace::ConsoleLocation::File { path, .. } => path.display().to_string(),
                };
                self.set_status_message(format!("Source not found for {what}"));
                false
            }
        }
    }

    /// Starts a `workspace/symbol` lookup for a stack frame's class. Returns
    /// false when there is no server to ask.
    fn lookup_frame_via_lsp(&mut self, class: &str, file: &str, line: usize) -> bool {
        let Some(manager) = self.lsp_manager() else {
            return false;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return false;
        }
        let language_id = if file.ends_with(".kt") || file.ends_with(".kts") {
            "kotlin"
        } else {
            "java"
        }
        .to_string();
        let (class, file) = (class.to_string(), file.to_string());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let result = stacktrace::lookup_frame_source(&manager, &language_id, &class, &file)
                .await
                .map(|path| (path, line));
            let _ = tx.send(result);
        });
        self.launch.frame_lookup = Some(rx);
        true
    }

    pub(super) fn poll_frame_lookup(&mut self) -> bool {
        let Some(rx) = self.launch.frame_lookup.as_mut() else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => {
                self.launch.frame_lookup = None;
                return false;
            }
        };
        self.launch.frame_lookup = None;
        match result {
            Ok((path, line)) => self.open_location(&path, line, 1),
            Err(message) => self.set_status_message(message),
        }
        true
    }

    /// Opens `path` at a 1-based line/column and leaves console focus.
    pub(crate) fn open_location(&mut self, path: &Path, line: usize, col: usize) {
        if let Err(e) = self.open_file(path) {
            self.set_status_message(format!("Failed to open {}: {e}", path.display()));
            return;
        }
        if matches!(
            self.mode,
            crate::mode::Mode::RunConsole | crate::mode::Mode::DebugPanel
        ) {
            self.mode = crate::mode::Mode::Normal;
        }
        let line0 = line.saturating_sub(1);
        self.buffer_mut()
            .cursor_mut()
            .set_position(line0, crate::unicode::GraphemeCol(col.saturating_sub(1)));
        self.buffer_mut().validate_cursor_position();
        self.center_cursor_in_viewport();
        self.mark_dirty();
    }
}

/// Parse `:ChangeSignature` key=value arguments into the JSON payload expected
/// by `hyperion.changeSignature`.
pub(crate) fn parse_change_signature_args(raw: &str) -> Result<serde_json::Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inspect") {
        return Ok(serde_json::json!({ "action": "inspect" }));
    }

    let mut obj = serde_json::Map::new();
    let mut add_params = Vec::new();
    for token in trimmed.split_whitespace() {
        let Some((key, val)) = token.split_once('=') else {
            return Err(format!(
                "Invalid :ChangeSignature token '{token}'. Expected rename=<n>, return=<T>, remove=<0,1>, reorder=<1,0>, or add=<Type:name[=default]>"
            ));
        };
        match key {
            "rename" | "name" | "newName" => {
                obj.insert("newName".to_string(), serde_json::json!(val));
            }
            "return" | "returnType" | "newReturnType" => {
                obj.insert("newReturnType".to_string(), serde_json::json!(val));
            }
            "remove" | "removeParameters" => {
                let indices: Result<Vec<usize>, _> =
                    val.split(',').map(|s| s.trim().parse::<usize>()).collect();
                let indices = indices.map_err(|_| {
                    format!("Invalid remove parameter indices '{val}'; expected comma-separated 0-based integers")
                })?;
                obj.insert("removeParameters".to_string(), serde_json::json!(indices));
            }
            "reorder" | "reorderParameters" => {
                let order: Result<Vec<usize>, _> =
                    val.split(',').map(|s| s.trim().parse::<usize>()).collect();
                let order = order.map_err(|_| {
                    format!("Invalid reorder indices '{val}'; expected comma-separated 0-based integers")
                })?;
                obj.insert("reorderParameters".to_string(), serde_json::json!(order));
            }
            "add" | "addParameter" => {
                let (spec, default_val) = match val.split_once('=') {
                    Some((lhs, rhs)) => (lhs, Some(rhs)),
                    None => (val, None),
                };
                let Some((ty, name)) = spec.split_once(':') else {
                    return Err(format!(
                        "Invalid add spec '{val}'; expected add=Type:name or add=Type:name=defaultValue"
                    ));
                };
                let mut entry = serde_json::json!({
                    "type": ty,
                    "name": name,
                });
                if let Some(def) = default_val {
                    entry["defaultValue"] = serde_json::json!(def);
                }
                add_params.push(entry);
            }
            other => {
                return Err(format!(
                    "Unknown :ChangeSignature option '{other}'. Use rename=, return=, remove=, reorder=, or add="
                ));
            }
        }
    }
    if !add_params.is_empty() {
        obj.insert(
            "addParameters".to_string(),
            serde_json::Value::Array(add_params),
        );
    }
    if obj.is_empty() {
        return Ok(serde_json::json!({ "action": "inspect" }));
    }
    obj.insert("apply".to_string(), serde_json::json!(true));
    Ok(serde_json::Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use crate::editor::test_panel::TestRunStatus;
    use crate::editor::Editor;
    use tokio::sync::oneshot;

    fn watch_result(editor: &mut Editor, passed: u64, failed: u64) {
        let status = if failed == 0 { "passed" } else { "failed" };
        let (tx, rx) = oneshot::channel();
        tx.send((
            "hyperion.runImpactedTests:watch".to_string(),
            Ok(serde_json::json!({
                "total": passed + failed,
                "passed": passed,
                "failed": failed,
                "elapsedMs": 80,
                "tests": [{"methodName": "appliesDiscount", "status": status, "durationMs": 2}]
            })),
        ))
        .expect("receiver is alive");
        editor.launch.server_command = Some(rx);
        assert!(editor.poll_server_command());
    }

    fn watch_save_without_impacted_tests(editor: &mut Editor, language_id: &str) {
        let (tx, rx) = oneshot::channel();
        tx.send((
            super::WATCH_UNSUPPORTED.to_string(),
            Err(language_id.to_string()),
        ))
        .expect("receiver is alive");
        editor.launch.server_command = Some(rx);
        editor.poll_server_command();
    }

    /// A watch button that silently does nothing looks broken.
    #[test]
    fn a_watch_save_says_once_that_the_language_server_cannot_find_impacted_tests() {
        let mut editor = Editor::new();
        editor.toggle_test_watch();

        watch_save_without_impacted_tests(&mut editor, "rust");
        assert_eq!(
            editor.status_message(),
            "Test watch does nothing here: the rust language server cannot find impacted tests (Hyperion can, for Java and Kotlin)"
        );

        editor.set_status_message("saved".to_string());
        watch_save_without_impacted_tests(&mut editor, "rust");
        assert_eq!(editor.status_message(), "saved", "the note is not repeated");

        // Turning watch on again is a new question, so it is answered again.
        editor.toggle_test_watch();
        editor.toggle_test_watch();
        watch_save_without_impacted_tests(&mut editor, "rust");
        assert!(editor
            .status_message()
            .starts_with("Test watch does nothing here"));
    }

    #[test]
    fn passing_watch_run_replaces_the_failure_shown_in_the_test_panel() {
        let mut editor = Editor::new();

        watch_result(&mut editor, 1, 0);
        assert!(
            !editor.is_test_panel_open(),
            "a passing save does not open the panel"
        );

        watch_result(&mut editor, 0, 1);
        assert!(editor.is_test_panel_open());
        assert_eq!(
            editor.test_panel().latest().map(|run| run.status),
            Some(TestRunStatus::Failed)
        );

        watch_result(&mut editor, 1, 0);
        assert_eq!(
            editor.test_panel().latest().map(|run| run.status),
            Some(TestRunStatus::Passed),
            "the panel shows the run that fixed the failure"
        );
    }
}
