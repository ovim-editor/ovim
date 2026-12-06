//! Editor-side execution of AI live debugger tools (`debug_*`).
//!
//! Bridges Ovim's built-in DAP manager and launch flow to AI agent tool calls,
//! enabling agents to inspect stops, manage breakpoints, step/continue,
//! evaluate expressions, mutate variables (`setVariable`), and hot-swap code
//! (`redefineClasses`) against any standard DAP adapter.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::Editor;
use crate::ai::tools::ToolResult;
use crate::dap::PendingDebugAction;
use crate::launch::plan::LaunchMode;

const DEFAULT_STEP_WAIT_MS: u64 = 2000;
const MAX_STEP_WAIT_MS: u64 = 10_000;
const SYNC_EVAL_TIMEOUT: Duration = Duration::from_secs(10);
const SYNC_HCR_TIMEOUT: Duration = Duration::from_secs(30);

impl Editor {
    /// Execute a built-in `debug_*` tool with full `&mut Editor` access.
    pub(crate) fn execute_debug_tool(
        &mut self,
        name: &str,
        args: &serde_json::Value,
    ) -> ToolResult {
        // Drain any newly arrived adapter events before inspecting or acting.
        self.process_dap_events();

        match name {
            "debug_state" => self.handle_debug_state_tool(args),
            "debug_breakpoint" => self.handle_debug_breakpoint_tool(args),
            "debug_start" => self.handle_debug_start_tool(args),
            "debug_stop" => self.handle_debug_stop_tool(),
            "debug_step" => self.handle_debug_step_tool(args),
            "debug_eval" => self.handle_debug_eval_tool(args),
            "debug_set_variable" => self.handle_debug_set_variable_tool(args),
            "debug_reload" => self.handle_debug_reload_tool(args),
            _ => ToolResult::Error(format!("unknown debug tool: {name}")),
        }
    }

    fn resolve_debug_path(&self, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("path must be non-empty".to_string());
        }
        let candidate = PathBuf::from(trimmed);
        if candidate
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("path traversal ('..') is not allowed".to_string());
        }
        if candidate.is_absolute() {
            return Ok(candidate);
        }
        let root = self
            .ai_effective_project_root()
            .or_else(|| std::env::current_dir().ok())
            .ok_or_else(|| "no project root available to resolve relative path".to_string())?;
        Ok(root.join(candidate))
    }

    fn handle_debug_state_tool(&self, args: &serde_json::Value) -> ToolResult {
        let tail_lines = args
            .get("tail_lines")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).min(200))
            .unwrap_or(25);
        ToolResult::Success(self.format_debug_state_snapshot(tail_lines))
    }

    pub(crate) fn format_debug_state_snapshot(&self, tail_lines: usize) -> String {
        let mgr = &self.dap_manager;
        let state = &mgr.state;
        let mut out = String::new();

        let status = if !mgr.is_active() {
            "inactive"
        } else if state.is_running {
            "running"
        } else {
            "stopped"
        };
        let _ = writeln!(out, "Debug Session: {status}");
        let _ = writeln!(
            out,
            "Auto Hot Code Replace on save: {}",
            if self.options.debug_auto_reload {
                "enabled"
            } else {
                "disabled"
            }
        );

        if mgr.is_active() {
            let cap_label = |v: Option<bool>| match v {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            };
            let _ = writeln!(
                out,
                "Capabilities: setVariable={}, redefineClasses={}, restartFrame={}, stepInTargets={}, logPoints={}, hitConditions={}",
                cap_label(mgr.supports_set_variable()),
                cap_label(mgr.supports_redefine_classes()),
                cap_label(mgr.supports_restart_frame()),
                cap_label(mgr.supports_step_in_targets()),
                cap_label(mgr.supports_log_points()),
                cap_label(mgr.supports_hit_conditions()),
            );
            if let Some(reason) = &state.stop_reason {
                let _ = writeln!(out, "Stop reason: {reason}");
            }
            if let Some(exc) = &state.exception {
                let _ = writeln!(out, "Exception: {exc}");
            }
            if let (Some(file), Some(line)) = (&state.execution_file, state.execution_line) {
                let _ = writeln!(out, "Location: {}:{line}", file.display());
            }
            if let Some(tid) = state.stopped_thread {
                let _ = writeln!(out, "Stopped thread: {tid}");
            }
        }

        if !state.threads.is_empty() {
            let _ = writeln!(out, "\nThreads ({}):", state.threads.len());
            for t in state.threads.iter().take(20) {
                let marker = if state.stopped_thread == Some(t.id) {
                    "*"
                } else {
                    " "
                };
                let _ = writeln!(out, "  {marker} #{}: {}", t.id, t.name);
            }
        }

        if !state.stack_frames.is_empty() {
            let _ = writeln!(out, "\nStack Frames ({}):", state.stack_frames.len());
            for (idx, frame) in state.stack_frames.iter().take(25).enumerate() {
                let marker = if idx == state.selected_frame {
                    ">"
                } else {
                    " "
                };
                let loc = frame
                    .source
                    .as_ref()
                    .and_then(|s| s.path.as_deref().or(s.name.as_deref()))
                    .unwrap_or("<unknown>");
                let _ = writeln!(
                    out,
                    "  {marker} [{idx}] {} ({loc}:{})",
                    frame.name, frame.line
                );
            }
        }

        if !state.scopes.is_empty() {
            let _ = writeln!(out, "\nVariables (frame [{}]):", state.selected_frame);
            for scope in &state.scopes {
                let _ = writeln!(out, "  {}:", scope.name);
                if let Some(vars) = state.variables.get(&scope.variables_reference) {
                    if vars.is_empty() {
                        let _ = writeln!(out, "    (empty)");
                    } else {
                        for var in vars.iter().take(40) {
                            match &var.type_ {
                                Some(ty) if !ty.is_empty() => {
                                    let _ =
                                        writeln!(out, "    {} ({ty}) = {}", var.name, var.value);
                                }
                                _ => {
                                    let _ = writeln!(out, "    {} = {}", var.name, var.value);
                                }
                            }
                        }
                    }
                } else {
                    let _ = writeln!(out, "    (loading...)");
                }
            }
        }

        if !state.watches.is_empty() {
            let _ = writeln!(out, "\nWatches ({}):", state.watches.len());
            for watch in &state.watches {
                match &watch.result {
                    Some(Ok(val)) => {
                        let _ = writeln!(out, "  {} = {val}", watch.expression);
                    }
                    Some(Err(err)) => {
                        let _ = writeln!(out, "  {} = <error: {err}>", watch.expression);
                    }
                    None => {
                        let _ = writeln!(out, "  {} = <pending>", watch.expression);
                    }
                }
            }
        }

        let bps = state.all_breakpoints();
        if !bps.is_empty() {
            let _ = writeln!(out, "\nBreakpoints ({}):", bps.len());
            for (path, bp) in bps {
                let verified = if bp.verified {
                    "verified"
                } else {
                    "unverified"
                };
                let enabled = if bp.enabled { "enabled" } else { "disabled" };
                let mut extras = Vec::new();
                if let Some(cond) = &bp.condition {
                    extras.push(format!("if {cond}"));
                }
                if let Some(hit) = &bp.hit_condition {
                    extras.push(format!("hit {hit}"));
                }
                if let Some(log) = &bp.log_message {
                    extras.push(format!("log {log:?}"));
                }
                let extra_str = if extras.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", extras.join(", "))
                };
                let _ = writeln!(
                    out,
                    "  {}:{} ({verified}, {enabled}){extra_str}",
                    path.display(),
                    bp.shown_line()
                );
            }
        } else {
            let _ = writeln!(out, "\nBreakpoints: none");
        }

        if tail_lines > 0 && !state.output_lines.is_empty() {
            let start = state.output_lines.len().saturating_sub(tail_lines);
            let slice = &state.output_lines[start..];
            let _ = writeln!(out, "\nRecent Debug Output ({} lines):", slice.len());
            for line in slice {
                let _ = writeln!(out, "  {line}");
            }
        }

        out.trim_end().to_string()
    }

    fn handle_debug_breakpoint_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        let Some(action) = args.get("action").and_then(|v| v.as_str()) else {
            return ToolResult::Error("'action' is required".to_string());
        };

        if action == "clear_all" {
            self.clear_all_breakpoints();
            self.dap_manager.request_breakpoint_sync();
            self.run_pending_debug_actions();
            return ToolResult::Success("Cleared all breakpoints.".to_string());
        }

        let path = match args
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => match self.resolve_debug_path(raw) {
                Ok(p) => p,
                Err(e) => return ToolResult::Error(e),
            },
            None => match self.buffer().file_path() {
                Some(p) => PathBuf::from(p),
                None => {
                    return ToolResult::Error(
                        "No 'path' provided and current buffer has no file path.".to_string(),
                    )
                }
            },
        };

        let Some(line) = args.get("line").and_then(|v| v.as_u64()).filter(|&l| l > 0) else {
            return ToolResult::Error("'line' must be a positive 1-based line number.".to_string());
        };

        let summary = match action {
            "set" => {
                if !self.dap_manager.state.has_breakpoint(&path, line) {
                    self.dap_manager.state.toggle_breakpoint(&path, line);
                }
                if let Some(cond) = args
                    .get("condition")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.dap_manager.state.set_breakpoint_condition(
                        &path,
                        line,
                        Some(cond.to_string()),
                    );
                }
                if let Some(hit) = args
                    .get("hit_condition")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.dap_manager.state.set_breakpoint_hit_condition(
                        &path,
                        line,
                        Some(hit.to_string()),
                    );
                }
                if let Some(log) = args
                    .get("log_message")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.dap_manager.state.set_breakpoint_log_message(
                        &path,
                        line,
                        Some(log.to_string()),
                    );
                }
                format!("Breakpoint set at {}:{line}", path.display())
            }
            "remove" => {
                let removed = self.dap_manager.state.remove_breakpoint(&path, line);
                if removed {
                    format!("Breakpoint removed at {}:{line}", path.display())
                } else {
                    format!("No breakpoint existed at {}:{line}", path.display())
                }
            }
            "toggle" => {
                self.dap_manager.state.toggle_breakpoint(&path, line);
                if self.dap_manager.state.has_breakpoint(&path, line) {
                    format!("Breakpoint set at {}:{line}", path.display())
                } else {
                    format!("Breakpoint removed at {}:{line}", path.display())
                }
            }
            other => {
                return ToolResult::Error(format!(
                "unknown breakpoint action '{other}'; expected set, remove, toggle, or clear_all"
            ))
            }
        };

        self.mark_dirty();
        if self.dap_manager.is_active() {
            self.dap_manager.request_breakpoint_sync();
            self.run_pending_debug_actions();
        }
        ToolResult::Success(summary)
    }

    fn handle_debug_start_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        if let Some(raw_path) = args
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let resolved = match self.resolve_debug_path(raw_path) {
                Ok(p) => p,
                Err(e) => return ToolResult::Error(e),
            };
            if !resolved.is_file() {
                return ToolResult::Error(format!(
                    "Cannot debug '{}': file does not exist",
                    resolved.display()
                ));
            }
            if let Err(e) = self.open_file(&resolved) {
                return ToolResult::Error(format!("Failed to open '{}': {e}", resolved.display()));
            }
        }

        if self.buffer().file_path().is_none() {
            return ToolResult::Error(
                "No file is open. Provide 'path' or open a runnable file first.".to_string(),
            );
        }

        let line_0based = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|l| l.saturating_sub(1) as usize)
            .unwrap_or_else(|| self.buffer().cursor().line());

        self.launch_at_position(LaunchMode::Debug, line_0based, 0);
        let file = self.buffer().file_path().unwrap_or("<unnamed>").to_string();
        ToolResult::Success(format!(
            "Started debug launch for {file}:{}. Use debug_state or debug_step to observe when the debugger attaches and hits breakpoints.",
            line_0based + 1
        ))
    }

    fn handle_debug_stop_tool(&mut self) -> ToolResult {
        let stopped_launch = self.launch_stop();
        let was_active = self.dap_manager.is_active();
        if was_active {
            self.dap_manager.request_stop();
            self.run_pending_debug_actions();
        }
        if stopped_launch || was_active {
            ToolResult::Success("Stopped debug session.".to_string())
        } else {
            ToolResult::Success("No active debug session to stop.".to_string())
        }
    }

    fn handle_debug_step_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        let Some(action) = args.get("action").and_then(|v| v.as_str()) else {
            return ToolResult::Error("'action' is required".to_string());
        };
        if !self.dap_manager.is_active() {
            return ToolResult::Error("No active debug session.".to_string());
        }

        let wait_ms = args
            .get("wait_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_STEP_WAIT_MS)
            .min(MAX_STEP_WAIT_MS);

        match action {
            "select_frame" => {
                let Some(idx) = args.get("frame_index").and_then(|v| v.as_u64()) else {
                    return ToolResult::Error(
                        "'frame_index' (0-based integer) is required for action='select_frame'."
                            .to_string(),
                    );
                };
                let idx = idx as usize;
                if idx >= self.dap_manager.state.stack_frames.len() {
                    return ToolResult::Error(format!(
                        "frame_index {idx} out of range (available frames: {})",
                        self.dap_manager.state.stack_frames.len()
                    ));
                }
                self.select_stack_frame(idx);
                self.run_pending_debug_actions();
                self.wait_for_frame_variables(Duration::from_millis(wait_ms.min(1500)));
                return ToolResult::Success(self.format_debug_state_snapshot(20));
            }
            "continue" => {
                self.dap_manager.queue(PendingDebugAction::Continue);
            }
            "pause" => {
                if self.is_debug_stopped() {
                    return ToolResult::Success(self.format_debug_state_snapshot(25));
                }
                self.dap_manager.queue(PendingDebugAction::Pause);
            }
            "restart_frame" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                if self.dap_manager.supports_restart_frame() != Some(true) {
                    return ToolResult::Error(
                        "Active debug adapter does not support restartFrame (Drop Frame)."
                            .to_string(),
                    );
                }
                let frame_index = match args.get("frame_index").and_then(|v| v.as_u64()) {
                    Some(idx) => {
                        let idx = idx as usize;
                        if idx >= self.dap_manager.state.stack_frames.len() {
                            return ToolResult::Error(format!(
                                "frame_index {idx} out of range (available frames: {})",
                                self.dap_manager.state.stack_frames.len()
                            ));
                        }
                        Some(idx)
                    }
                    None => None,
                };
                self.dap_manager
                    .queue(PendingDebugAction::RestartFrame { frame_index });
            }
            "step_over" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                self.dap_manager.queue(PendingDebugAction::StepOver);
            }
            "step_in" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                self.dap_manager.queue(PendingDebugAction::StepIn);
            }
            "step_out" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                self.dap_manager.queue(PendingDebugAction::StepOut);
            }
            other => {
                return ToolResult::Error(format!("unknown debug_step action '{other}'"));
            }
        }

        // Clear stale frames before dispatching so our wait loop detects the new stop.
        self.dap_manager.state.stack_frames.clear();
        self.dap_manager.state.scopes.clear();
        self.dap_manager.state.variables.clear();
        self.dap_manager.state.is_running = true;
        self.run_pending_debug_actions();

        self.wait_for_stop_or_end(Duration::from_millis(wait_ms));
        ToolResult::Success(self.format_debug_state_snapshot(25))
    }

    fn wait_for_stop_or_end(&mut self, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        let mut stopped_at: Option<Instant> = None;

        while Instant::now() < deadline {
            self.process_dap_events();
            self.run_pending_debug_actions();
            let _ = self.poll_launch();

            if !self.dap_manager.is_active() {
                break;
            }
            if self.is_debug_stopped() && !self.dap_manager.state.stack_frames.is_empty() {
                let has_vars = !self.dap_manager.state.scopes.is_empty()
                    && self.dap_manager.state.scopes.iter().all(|s| {
                        self.dap_manager
                            .state
                            .variables
                            .contains_key(&s.variables_reference)
                    });
                if has_vars {
                    break;
                }
                let since = *stopped_at.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(250) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_frame_variables(&mut self, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        while Instant::now() < deadline {
            self.process_dap_events();
            self.run_pending_debug_actions();
            let has_vars = !self.dap_manager.state.scopes.is_empty()
                && self.dap_manager.state.scopes.iter().all(|s| {
                    self.dap_manager
                        .state
                        .variables
                        .contains_key(&s.variables_reference)
                });
            if has_vars {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn handle_debug_eval_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        if !self.dap_manager.is_active() {
            return ToolResult::Error("No active debug session.".to_string());
        }
        let Some(expression) = args
            .get("expression")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolResult::Error(
                "'expression' is required and must be non-empty.".to_string(),
            );
        };

        let frame_id = if let Some(idx) = args.get("frame_index").and_then(|v| v.as_u64()) {
            let idx = idx as usize;
            match self.dap_manager.state.stack_frames.get(idx) {
                Some(f) => Some(f.id),
                None => {
                    return ToolResult::Error(format!(
                        "frame_index {idx} out of range (available frames: {})",
                        self.dap_manager.state.stack_frames.len()
                    ))
                }
            }
        } else {
            self.selected_frame_id()
        };

        match self
            .dap_manager
            .evaluate_sync(expression.to_string(), frame_id, SYNC_EVAL_TIMEOUT)
        {
            Ok((value, type_, _var_ref)) => {
                let text = match type_ {
                    Some(ty) if !ty.is_empty() => format!("{expression} ({ty}) = {value}"),
                    _ => format!("{expression} = {value}"),
                };
                self.set_status_message(text.clone());
                ToolResult::Success(text)
            }
            Err(e) => ToolResult::Error(format!("Evaluate '{expression}' failed: {e}")),
        }
    }

    fn handle_debug_set_variable_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        if !self.is_debug_stopped() {
            return ToolResult::Error("Not stopped at a debug frame.".to_string());
        }
        if self.dap_manager.supports_set_variable() != Some(true) {
            return ToolResult::Error(
                "Active debug adapter does not support setVariable.".to_string(),
            );
        }
        let Some(name) = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolResult::Error("'name' is required and must be non-empty.".to_string());
        };
        let Some(value) = args
            .get("value")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolResult::Error("'value' is required and must be non-empty.".to_string());
        };

        let Some(variables_reference) = self
            .dap_manager
            .state
            .variables
            .iter()
            .find_map(|(&var_ref, vars)| vars.iter().any(|v| v.name == name).then_some(var_ref))
        else {
            return ToolResult::Error(format!("Variable '{name}' not found in current frame."));
        };

        match self.dap_manager.set_variable_sync(
            variables_reference,
            name.to_string(),
            value.to_string(),
            SYNC_EVAL_TIMEOUT,
        ) {
            Ok(updated) => {
                if let Some(vars) = self
                    .dap_manager
                    .state
                    .variables
                    .get_mut(&variables_reference)
                {
                    if let Some(var) = vars.iter_mut().find(|v| v.name == name) {
                        var.value = updated.value.clone();
                        if updated.type_.is_some() {
                            var.type_ = updated.type_.clone();
                        }
                        var.variables_reference = updated.variables_reference;
                    }
                }
                self.dap_manager.queue(PendingDebugAction::RefreshWatches);
                self.run_pending_debug_actions();
                self.refresh_debug_inline_values();
                self.mark_dirty();
                let summary = match &updated.type_ {
                    Some(ty) if !ty.is_empty() => format!("{name} ({ty}) = {}", updated.value),
                    _ => format!("{name} = {}", updated.value),
                };
                self.set_status_message(summary.clone());
                ToolResult::Success(summary)
            }
            Err(e) => ToolResult::Error(format!("setVariable '{name}' failed: {e}")),
        }
    }

    fn handle_debug_reload_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        if !self.dap_manager.is_active() {
            return ToolResult::Error("No active debug session.".to_string());
        }
        if self.dap_manager.supports_redefine_classes() != Some(true) {
            return ToolResult::Error(
                "Active debug adapter does not support Hot Code Replace (redefineClasses)."
                    .to_string(),
            );
        }

        let mut source_files = Vec::new();
        if let Some(arr) = args.get("source_files").and_then(|v| v.as_array()) {
            for item in arr {
                let Some(raw) = item.as_str() else {
                    return ToolResult::Error(
                        "'source_files' entries must be strings.".to_string(),
                    );
                };
                match self.resolve_debug_path(raw) {
                    Ok(p) => source_files.push(p.to_string_lossy().into_owned()),
                    Err(e) => return ToolResult::Error(e),
                }
            }
        }

        match self
            .dap_manager
            .redefine_classes_sync(source_files, SYNC_HCR_TIMEOUT)
        {
            Ok(outcome) => {
                let mut lines = Vec::new();
                let headline = outcome.message.clone().unwrap_or_else(|| {
                    if outcome.reloaded_classes.is_empty() {
                        "Hot Code Replace: no modified classes found.".to_string()
                    } else {
                        format!(
                            "Hot Code Replace reloaded {} class(es).",
                            outcome.reloaded_classes.len()
                        )
                    }
                });
                self.dap_manager.log_console(headline.clone());
                self.set_status_message(headline.clone());
                self.mark_dirty();
                lines.push(headline);
                if !outcome.reloaded_classes.is_empty() {
                    lines.push(format!(
                        "Reloaded classes: {}",
                        outcome.reloaded_classes.join(", ")
                    ));
                }
                if !outcome.not_loaded_classes.is_empty() {
                    lines.push(format!(
                        "Not yet loaded: {}",
                        outcome.not_loaded_classes.join(", ")
                    ));
                }
                if !outcome.failed_classes.is_empty() {
                    lines.push(format!(
                        "Failed classes: {}",
                        outcome.failed_classes.join(", ")
                    ));
                }
                if outcome.active_frame_obsolete {
                    lines.push(
                        "Active frame is obsolete (call debug_step with action='restart_frame' or pass restart_frame=true to re-enter updated code)."
                            .to_string(),
                    );
                }
                let want_restart = args
                    .get("restart_frame")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if want_restart && self.is_debug_stopped() {
                    if self.dap_manager.supports_restart_frame() == Some(true) {
                        if let Some(frame_id) = self.selected_frame_id() {
                            match self
                                .dap_manager
                                .restart_frame_sync(frame_id, SYNC_EVAL_TIMEOUT)
                            {
                                Ok(()) => {
                                    self.dap_manager.state.stack_frames.clear();
                                    self.dap_manager.state.scopes.clear();
                                    self.dap_manager.state.variables.clear();
                                    self.dap_manager.state.is_running = true;
                                    self.wait_for_stop_or_end(Duration::from_millis(1500));
                                    lines.push(
                                        "Restarted stack frame (re-entered updated method)."
                                            .to_string(),
                                    );
                                }
                                Err(err) => {
                                    lines.push(format!("restartFrame failed: {err}"));
                                }
                            }
                        }
                    } else {
                        lines.push(
                            "Skipped restart_frame: active adapter does not support restartFrame."
                                .to_string(),
                        );
                    }
                }
                ToolResult::Success(lines.join("\n"))
            }
            Err(e) => {
                let msg = format!("Hot Code Replace failed: {e}");
                self.dap_manager.log_console(msg.clone());
                self.set_status_message(msg.clone());
                ToolResult::Error(msg)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::tools::builtins::register_builtins;
    use crate::ai::tools::ToolRegistry;
    use crate::commands::execute_command;
    use crate::dap::types::{DapScope, DapSourceResponse, DapStackFrame, DapThread, DapVariable};
    use std::path::Path;

    #[test]
    fn debug_tools_are_registered_with_valid_schemas() {
        let mut registry = ToolRegistry::new();
        register_builtins(&mut registry);

        for name in [
            "debug_state",
            "debug_breakpoint",
            "debug_start",
            "debug_stop",
            "debug_step",
            "debug_eval",
            "debug_set_variable",
            "debug_reload",
        ] {
            assert!(
                registry.get(name).is_some(),
                "expected builtin tool '{name}' to be registered"
            );
        }
    }

    #[test]
    fn debug_auto_reload_option_defaults_true_and_toggles_via_set() {
        let mut editor = Editor::with_content("class App {}\n");
        assert!(editor.options.debug_auto_reload);

        let _ = execute_command(&mut editor, "set nodebug_auto_reload");
        assert!(!editor.options.debug_auto_reload);

        let _ = execute_command(&mut editor, "set debug_auto_reload");
        assert!(editor.options.debug_auto_reload);

        // Inactive session must never queue HCR even when option is enabled.
        assert!(!editor.maybe_auto_hcr_for_path(Path::new("/tmp/App.java")));
    }

    #[test]
    fn debug_breakpoint_tool_sets_toggles_removes_and_clears() {
        let mut editor = Editor::with_content("public class App {\n  void run() {}\n}\n");
        let path = "/tmp/App.java";

        let res = editor.execute_debug_tool(
            "debug_breakpoint",
            &serde_json::json!({
                "action": "set",
                "path": path,
                "line": 2,
                "condition": "x > 5",
                "hit_condition": ">=2",
                "log_message": "x={x}"
            }),
        );
        assert!(matches!(res, ToolResult::Success(ref s) if s.contains("Breakpoint set")));
        let bp = editor
            .dap_manager
            .state
            .breakpoint_at(Path::new(path), 2)
            .expect("breakpoint should exist");
        assert_eq!(bp.condition.as_deref(), Some("x > 5"));
        assert_eq!(bp.hit_condition.as_deref(), Some(">=2"));
        assert_eq!(bp.log_message.as_deref(), Some("x={x}"));

        let state_res = editor.execute_debug_tool("debug_state", &serde_json::json!({}));
        match state_res {
            ToolResult::Success(text) => {
                assert!(text.contains("Debug Session: inactive"));
                assert!(text.contains("/tmp/App.java:2"));
                assert!(text.contains("if x > 5"));
                assert!(text.contains("hit >=2"));
            }
            other => panic!("expected Success, got {other:?}"),
        }

        let rem = editor.execute_debug_tool(
            "debug_breakpoint",
            &serde_json::json!({
                "action": "remove",
                "path": path,
                "line": 2
            }),
        );
        assert!(matches!(rem, ToolResult::Success(ref s) if s.contains("removed")));
        assert!(!editor.dap_manager.state.has_breakpoint(Path::new(path), 2));

        // Toggle on then clear_all
        let _ = editor.execute_debug_tool(
            "debug_breakpoint",
            &serde_json::json!({ "action": "toggle", "path": path, "line": 3 }),
        );
        assert!(editor.dap_manager.state.has_breakpoint(Path::new(path), 3));
        let _ = editor.execute_debug_tool(
            "debug_breakpoint",
            &serde_json::json!({ "action": "clear_all" }),
        );
        assert!(editor.dap_manager.state.all_breakpoints().is_empty());
    }

    #[test]
    fn debug_state_renders_stopped_frames_locals_and_output() {
        let mut editor = Editor::with_content("class Main {}\n");
        let state = &mut editor.dap_manager.state;
        state.session_active = true;
        state.is_running = false;
        state.stopped_thread = Some(1);
        state.stop_reason = Some("breakpoint".to_string());
        state.execution_file = Some(PathBuf::from("/proj/Main.java"));
        state.execution_line = Some(14);
        state.threads = vec![DapThread {
            id: 1,
            name: "main".to_string(),
        }];
        state.stack_frames = vec![DapStackFrame {
            id: 100,
            name: "Main.compute".to_string(),
            source: Some(DapSourceResponse {
                name: Some("Main.java".to_string()),
                path: Some("/proj/Main.java".to_string()),
            }),
            line: 14,
            column: 1,
            can_restart: Some(true),
        }];
        state.scopes = vec![DapScope {
            name: "Locals".to_string(),
            variables_reference: 7,
            expensive: false,
        }];
        state.variables.insert(
            7,
            vec![DapVariable {
                name: "total".to_string(),
                value: "42".to_string(),
                type_: Some("int".to_string()),
                variables_reference: 0,
            }],
        );
        state.output_lines.push("started server".to_string());

        let snapshot = editor.format_debug_state_snapshot(10);
        assert!(snapshot.contains("Debug Session: stopped"));
        assert!(snapshot.contains("Location: /proj/Main.java:14"));
        assert!(snapshot.contains("[0] Main.compute (/proj/Main.java:14)"));
        assert!(snapshot.contains("total (int) = 42"));
        assert!(snapshot.contains("started server"));
    }

    #[test]
    fn debug_action_tools_report_clear_errors_without_active_session() {
        let mut editor = Editor::with_content("class Main {}\n");

        for (tool, args, expected) in [
            (
                "debug_step",
                serde_json::json!({ "action": "step_over" }),
                "No active debug session",
            ),
            (
                "debug_eval",
                serde_json::json!({ "expression": "1 + 1" }),
                "No active debug session",
            ),
            (
                "debug_set_variable",
                serde_json::json!({ "name": "x", "value": "10" }),
                "Not stopped",
            ),
            (
                "debug_reload",
                serde_json::json!({}),
                "No active debug session",
            ),
        ] {
            match editor.execute_debug_tool(tool, &args) {
                ToolResult::Error(err) => assert!(
                    err.contains(expected),
                    "{tool}: expected '{expected}', got '{err}'"
                ),
                other => panic!("{tool}: expected Error, got {other:?}"),
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inline_debug_values_render_locals_and_return_value_and_respect_option() {
        use crate::editor::decoration::DecorationSource;

        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("Calc.java");
        std::fs::write(
            &file,
            "class Calc {\n    int compute(int x) {\n        int y = x + 1;\n        int sum = x + y;\n        return sum;\n    }\n}\n",
        )
        .expect("write java file");

        let mut editor = Editor::new();
        editor.open_file(&file).expect("open file");
        assert!(editor.options.debug_inline_values);

        {
            let state = &mut editor.dap_manager.state;
            state.session_active = true;
            state.is_running = false;
            state.stopped_thread = Some(1);
            state.execution_file = Some(file.clone());
            state.execution_line = Some(5); // `return sum;`
            state.scopes = vec![DapScope {
                name: "Locals".to_string(),
                variables_reference: 11,
                expensive: false,
            }];
            state.variables.insert(
                11,
                vec![
                    DapVariable {
                        name: "x".to_string(),
                        value: "10".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                    DapVariable {
                        name: "y".to_string(),
                        value: "11".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                    DapVariable {
                        name: "sum".to_string(),
                        value: "21".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                    DapVariable {
                        name: "<return value>".to_string(),
                        value: "21".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                ],
            );
        }

        editor.refresh_debug_inline_values();
        let debug_decs: Vec<String> = editor
            .decorations
            .iter_all()
            .filter(|(_, d)| d.source == DecorationSource::DebugValue)
            .map(|(_, d)| d.text.clone())
            .collect();
        assert!(
            debug_decs
                .iter()
                .any(|t| t.contains("x = 10") && t.contains("y = 11")),
            "expected inline x/y values, got: {debug_decs:?}"
        );
        assert!(
            debug_decs
                .iter()
                .any(|t| t.contains("↩ 21") && t.contains("sum = 21")),
            "expected return value and sum on exec line, got: {debug_decs:?}"
        );

        // Disabling via `:set nodebug_inline_values` clears all DebugValue decorations.
        let _ = execute_command(&mut editor, "set nodebug_inline_values");
        assert!(!editor.options.debug_inline_values);
        assert_eq!(
            editor
                .decorations
                .iter_all()
                .filter(|(_, d)| d.source == DecorationSource::DebugValue)
                .count(),
            0
        );

        // Re-enabling restores them immediately.
        let _ = execute_command(&mut editor, "set debug_inline_values");
        assert!(editor.options.debug_inline_values);
        assert!(editor
            .decorations
            .iter_all()
            .any(|(_, d)| d.source == DecorationSource::DebugValue));
    }
}
