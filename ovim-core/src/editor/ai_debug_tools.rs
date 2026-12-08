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
            "debug_watchpoint" => self.handle_debug_watchpoint_tool(args),
            "debug_trace" => self.handle_debug_trace_tool(args),
            "verify_change" => self.handle_verify_change_tool(args),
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
                "Capabilities: setVariable={}, redefineClasses={}, restartFrame={}, stepBack={}, stepInTargets={}, dataBreakpoints={}, logPoints={}, hitConditions={}",
                cap_label(mgr.supports_set_variable()),
                cap_label(mgr.supports_redefine_classes()),
                cap_label(mgr.supports_restart_frame()),
                cap_label(mgr.supports_step_back()),
                cap_label(mgr.supports_step_in_targets()),
                cap_label(mgr.supports_data_breakpoints()),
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

        if !state.deadlocks.is_empty() {
            let _ = writeln!(out, "\nDeadlocks ({}):", state.deadlocks.len());
            for dl in &state.deadlocks {
                let _ = writeln!(out, "  ! {}", dl.description);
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
                let mut meta = Vec::new();
                if t.deadlocked == Some(true) {
                    meta.push("DEADLOCKED".to_string());
                }
                if let Some(status) = t.status.as_deref().filter(|s| !s.is_empty()) {
                    meta.push(status.to_string());
                }
                if let Some(mon) = t.contended_monitor.as_deref().filter(|m| !m.is_empty()) {
                    meta.push(format!("waiting on {mon}"));
                }
                if meta.is_empty() {
                    let _ = writeln!(out, "  {marker} #{}: {}", t.id, t.name);
                } else {
                    let _ = writeln!(
                        out,
                        "  {marker} #{}: {} [{}]",
                        t.id,
                        t.name,
                        meta.join(", ")
                    );
                }
            }
        }

        if !state.step_in_targets.is_empty() {
            let _ = writeln!(out, "\nStep-In Targets ({}):", state.step_in_targets.len());
            for target in state.step_in_targets.iter().take(15) {
                let _ = writeln!(out, "  [{}] {}", target.id, target.label);
            }
        }

        if !state.data_watchpoints.is_empty() {
            let _ = writeln!(out, "\nWatchpoints ({}):", state.data_watchpoints.len());
            for wp in &state.data_watchpoints {
                let verified = if wp.verified {
                    "verified"
                } else {
                    "unverified"
                };
                let _ = writeln!(
                    out,
                    "  {} [{}] ({verified})",
                    wp.description, wp.access_type
                );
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
                if let Some(target_id) = args.get("target_id").and_then(|v| v.as_u64()) {
                    self.dap_manager
                        .queue(PendingDebugAction::StepInTarget { target_id });
                } else {
                    self.dap_manager.queue(PendingDebugAction::StepIn);
                }
            }
            "run_to_cursor" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                let Some(line) = args
                    .get("line")
                    .and_then(|v| v.as_u64())
                    .filter(|&l| l >= 1)
                else {
                    return ToolResult::Error(
                        "'line' (1-based integer >= 1) is required for action='run_to_cursor'."
                            .to_string(),
                    );
                };
                let path = if let Some(raw) = args.get("path").and_then(|v| v.as_str()) {
                    match self.resolve_debug_path(raw) {
                        Ok(p) => p,
                        Err(e) => return ToolResult::Error(e),
                    }
                } else if let Some(current) = self.buffer().file_path() {
                    PathBuf::from(current)
                } else {
                    return ToolResult::Error(
                        "'path' is required for action='run_to_cursor' when no file is open."
                            .to_string(),
                    );
                };
                self.dap_manager
                    .queue(PendingDebugAction::RunToCursor { path, line });
            }
            "step_out" => {
                if !self.is_debug_stopped() {
                    return ToolResult::Error("Debugger is not currently stopped.".to_string());
                }
                self.dap_manager.queue(PendingDebugAction::StepOut);
            }
            "step_back" => {
                if self.dap_manager.supports_step_back() == Some(false) {
                    return ToolResult::Error(
                        "Active debug adapter does not support stepBack (supportsStepBack=false)."
                            .to_string(),
                    );
                }
                self.dap_manager.queue(PendingDebugAction::StepBack);
            }
            "reverse_continue" => {
                if self.dap_manager.supports_step_back() == Some(false) {
                    return ToolResult::Error(
                        "Active debug adapter does not support reverseContinue (supportsStepBack=false)."
                            .to_string(),
                    );
                }
                self.dap_manager.queue(PendingDebugAction::ReverseContinue);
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

    fn handle_debug_watchpoint_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        let Some(action) = args.get("action").and_then(|v| v.as_str()) else {
            return ToolResult::Error("'action' is required".to_string());
        };
        match action {
            "list" => {
                if self.dap_manager.state.data_watchpoints.is_empty() {
                    return ToolResult::Success("Watchpoints: none".to_string());
                }
                let lines = self
                    .dap_manager
                    .state
                    .data_watchpoints
                    .iter()
                    .map(|wp| {
                        format!(
                            "  {} [{}] (dataId={}, {})",
                            wp.description,
                            wp.access_type,
                            wp.data_id,
                            if wp.verified {
                                "verified"
                            } else {
                                "unverified"
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                ToolResult::Success(format!(
                    "Watchpoints ({}):\n{lines}",
                    self.dap_manager.state.data_watchpoints.len()
                ))
            }
            "clear" => {
                self.dap_manager.state.data_watchpoints.clear();
                if self.dap_manager.is_active()
                    && self.dap_manager.supports_data_breakpoints() == Some(true)
                {
                    if let Err(e) = self
                        .dap_manager
                        .sync_watchpoints_sync(Vec::new(), SYNC_EVAL_TIMEOUT)
                    {
                        return ToolResult::Error(format!("Failed to clear watchpoints: {e}"));
                    }
                }
                self.mark_dirty();
                ToolResult::Success("Cleared all watchpoints.".to_string())
            }
            "remove" => {
                let Some(target) = args.get("target").and_then(|v| v.as_str()).map(str::trim)
                else {
                    return ToolResult::Error(
                        "'target' is required for action='remove'.".to_string(),
                    );
                };
                if target.is_empty() {
                    return ToolResult::Error("'target' must be non-empty.".to_string());
                }
                let before = self.dap_manager.state.data_watchpoints.len();
                self.dap_manager.state.data_watchpoints.retain(|wp| {
                    wp.target != target && wp.description != target && wp.data_id != target
                });
                if self.dap_manager.state.data_watchpoints.len() == before {
                    return ToolResult::Error(format!("No active watchpoint matching '{target}'."));
                }
                if self.dap_manager.is_active()
                    && self.dap_manager.supports_data_breakpoints() == Some(true)
                {
                    let remaining = self
                        .dap_manager
                        .state
                        .data_watchpoints
                        .iter()
                        .map(|wp| wp.to_dap())
                        .collect();
                    if let Err(e) = self
                        .dap_manager
                        .sync_watchpoints_sync(remaining, SYNC_EVAL_TIMEOUT)
                    {
                        return ToolResult::Error(format!("Failed to sync watchpoints: {e}"));
                    }
                }
                self.mark_dirty();
                ToolResult::Success(format!("Removed watchpoint '{target}'."))
            }
            "add" => {
                if !self.dap_manager.is_active() {
                    return ToolResult::Error("No active debug session.".to_string());
                }
                if self.dap_manager.supports_data_breakpoints() != Some(true) {
                    return ToolResult::Error(
                        "Active debug adapter does not support field watchpoints (supportsDataBreakpoints=false)."
                            .to_string(),
                    );
                }
                let Some(target) = args.get("target").and_then(|v| v.as_str()).map(str::trim)
                else {
                    return ToolResult::Error("'target' is required for action='add'.".to_string());
                };
                if target.is_empty() {
                    return ToolResult::Error("'target' must be non-empty.".to_string());
                }
                let access_type = args
                    .get("access_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("write")
                    .to_string();
                let condition = args
                    .get("condition")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let hit_condition = args
                    .get("hit_condition")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let variables_reference =
                    self.dap_manager
                        .state
                        .variables
                        .iter()
                        .find_map(|(&var_ref, vars)| {
                            vars.iter().any(|v| v.name == target).then_some(var_ref)
                        });
                let frame_id = self.selected_frame_id();
                match self.dap_manager.add_watchpoint_sync(
                    target.to_string(),
                    access_type.clone(),
                    variables_reference,
                    frame_id,
                    condition.clone(),
                    hit_condition.clone(),
                    SYNC_EVAL_TIMEOUT,
                ) {
                    Ok((info, verified_bps)) => {
                        let Some(data_id) = info.data_id else {
                            return ToolResult::Error(format!(
                                "Adapter could not create watchpoint for '{target}'"
                            ));
                        };
                        let description = if info.description.is_empty() {
                            target.to_string()
                        } else {
                            info.description
                        };
                        let wps = &mut self.dap_manager.state.data_watchpoints;
                        wps.retain(|wp| wp.data_id != data_id);
                        wps.push(crate::dap::state::DataWatchpointState {
                            data_id: data_id.clone(),
                            target: target.to_string(),
                            description: description.clone(),
                            access_type: access_type.clone(),
                            condition,
                            hit_condition,
                            verified: true,
                        });
                        for (wp, reply) in wps.iter_mut().zip(verified_bps.iter()) {
                            wp.verified = reply.verified;
                        }
                        self.mark_dirty();
                        ToolResult::Success(format!(
                            "Watchpoint active on {description} ({access_type}, dataId={data_id})."
                        ))
                    }
                    Err(e) => ToolResult::Error(format!("Failed to add watchpoint: {e}")),
                }
            }
            other => ToolResult::Error(format!("unknown debug_watchpoint action '{other}'")),
        }
    }

    fn handle_debug_trace_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        if !self.dap_manager.is_active() {
            return ToolResult::Error("No active debug session.".to_string());
        }
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("list");
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 200));

        if action == "runtime_info" {
            let prefix = args
                .get("prefix")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return match self
                .dap_manager
                .runtime_info_sync(prefix, limit, true, SYNC_EVAL_TIMEOUT)
            {
                Ok(val) => {
                    let mut out = String::from("Runtime Info:\n");
                    let loaded = val
                        .get("totalLoadedClasses")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let _ = writeln!(out, "  Loaded classes: {loaded}");
                    if let Some(classes) = val
                        .get("loadedClasses")
                        .or_else(|| val.get("classes"))
                        .and_then(|v| v.as_array())
                    {
                        for cls in classes.iter().take(limit.unwrap_or(25)) {
                            let name = cls
                                .as_str()
                                .or_else(|| cls.get("name").and_then(|v| v.as_str()))
                                .unwrap_or("?");
                            let _ = writeln!(out, "    - {name}");
                        }
                    }
                    let threads_arr = val
                        .get("threads")
                        .and_then(|v| v.as_array())
                        .filter(|a| !a.is_empty())
                        .or_else(|| val.get("contendedThreads").and_then(|v| v.as_array()));
                    let thread_count = val
                        .get("threadCount")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .or_else(|| threads_arr.map(|a| a.len()))
                        .unwrap_or(0);
                    if thread_count > 0 || threads_arr.is_some_and(|a| !a.is_empty()) {
                        let _ = writeln!(out, "  Threads ({thread_count}):");
                        if let Some(threads) = threads_arr {
                            for t in threads.iter().take(30) {
                                let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                                let status =
                                    t.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                                let _ = writeln!(out, "    - {name} [{status}]");
                            }
                        }
                    }
                    if let Some(deadlocks) = val.get("deadlocks").and_then(|v| v.as_array()) {
                        if !deadlocks.is_empty() {
                            let _ = writeln!(out, "  Deadlocks ({}):", deadlocks.len());
                            for d in deadlocks {
                                let desc = d
                                    .get("description")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("deadlock detected");
                                let _ = writeln!(out, "    ! {desc}");
                            }
                        }
                    }
                    ToolResult::Success(out)
                }
                Err(e) => ToolResult::Error(format!("runtimeInfo failed: {e}")),
            };
        }

        let index = args
            .get("index")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        match self.dap_manager.execution_trace_sync(
            action.to_string(),
            index,
            limit,
            SYNC_EVAL_TIMEOUT,
        ) {
            Ok(val) => {
                let mut out = String::new();
                let total = val
                    .get("total")
                    .or_else(|| val.get("count"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cursor = val.get("cursor").and_then(|v| v.as_u64());
                let time_travel = val
                    .get("isTimeTraveling")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let _ = writeln!(
                    out,
                    "Execution Trace (action={action}, total={total}, cursor={}, timeTraveling={time_travel}):",
                    cursor
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "live".to_string())
                );
                if let Some(entries) = val.get("entries").and_then(|v| v.as_array()) {
                    for entry in entries.iter().take(limit.unwrap_or(25)) {
                        let idx = entry.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                        let reason = entry
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("stop");
                        let loc = entry
                            .get("location")
                            .or_else(|| entry.get("method"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let _ = writeln!(out, "  #{idx} [{reason}] {loc}");
                    }
                } else if let Some(entry) = val.get("entry") {
                    let _ = writeln!(
                        out,
                        "{}",
                        serde_json::to_string_pretty(entry).unwrap_or_else(|_| entry.to_string())
                    );
                }
                ToolResult::Success(out)
            }
            Err(e) => ToolResult::Error(format!("executionTrace failed: {e}")),
        }
    }

    fn handle_verify_change_tool(&mut self, args: &serde_json::Value) -> ToolResult {
        let run_impacted = args
            .get("run_impacted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let include_runtime = args
            .get("include_runtime")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        if run_impacted {
            self.run_impacted_tests(false);
        }

        let mut out = String::new();
        let summary = self.format_local_verify_summary();
        let _ = writeln!(out, "{summary}");

        let diags = &self.lsp.state.current_file_diagnostics;
        if !diags.is_empty() {
            let _ = writeln!(out, "\nCurrent buffer diagnostics ({}):", diags.len());
            for d in diags.iter().take(20) {
                let sev = match d.severity {
                    Some(lsp_types::DiagnosticSeverity::ERROR) => "ERROR",
                    Some(lsp_types::DiagnosticSeverity::WARNING) => "WARN",
                    Some(lsp_types::DiagnosticSeverity::INFORMATION) => "INFO",
                    Some(lsp_types::DiagnosticSeverity::HINT) => "HINT",
                    _ => "DIAG",
                };
                let line = d.range.start.line + 1;
                let msg = d.message.replace('\n', " ");
                let _ = writeln!(out, "  [{sev}] L{line}: {msg}");
            }
        }

        if let Some(run) = self.test_panel().latest() {
            let _ = writeln!(
                out,
                "\nLatest test run: {:?}{}",
                run.status,
                run.summary
                    .as_deref()
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default()
            );
            for failure in run.failures.iter().take(15) {
                let name = failure.test_name.as_deref().unwrap_or("test");
                let _ = writeln!(out, "  ✗ {name}: {}", failure.message);
            }
        }

        if include_runtime && self.dap_manager.is_active() {
            match self
                .dap_manager
                .runtime_info_sync(None, Some(10), true, Duration::from_secs(2))
            {
                Ok(val) => {
                    let loaded = val
                        .get("totalLoadedClasses")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let thread_count = val
                        .get("threadCount")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .or_else(|| {
                            val.get("threads")
                                .and_then(|v| v.as_array())
                                .map(|a| a.len())
                        })
                        .unwrap_or(0);
                    let deadlocks = val
                        .get("deadlocks")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    let _ = writeln!(
                        out,
                        "\nLive Runtime: {loaded} loaded classes, {thread_count} threads, {deadlocks} deadlock(s)"
                    );
                }
                Err(_) => {
                    let _ = writeln!(
                        out,
                        "\nLive Debug Session: active (deadlocks={})",
                        self.debug_state().deadlocks.len()
                    );
                }
            }
        }

        ToolResult::Success(out)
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
            "debug_watchpoint",
            "debug_trace",
            "verify_change",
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
            status: Some("RUNNING".to_string()),
            ..Default::default()
        }];
        state.stack_frames = vec![DapStackFrame {
            id: 100,
            name: "Main.compute".to_string(),
            source: Some(DapSourceResponse {
                name: Some("Main.java".to_string()),
                path: Some("/proj/Main.java".to_string()),
                source_reference: None,
            }),
            line: 14,
            column: 1,
            can_restart: Some(true),
            presentation_hint: None,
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
        // The buffer stores the resolved path (`/private/var/...` on macOS).
        let file = dir
            .path()
            .canonicalize()
            .expect("tempdir path")
            .join("Calc.java");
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inline_debug_values_stay_inside_the_paused_method() {
        use crate::editor::decoration::{DecorationPlacement, DecorationSource};

        let dir = tempfile::tempdir().expect("tempdir");
        // The buffer stores the resolved path (`/private/var/...` on macOS).
        let file = dir
            .path()
            .canonicalize()
            .expect("tempdir path")
            .join("PricingEngine.java");
        std::fs::write(
            &file,
            concat!(
                "class PricingEngine {\n",
                "    static int netPrice(int unitCents, int qty) {\n",
                "        int subtotal = unitCents * qty;\n",
                "        return subtotal;\n",
                "    }\n",
                "\n",
                "    public static void main(String[] args) {\n",
                "        int qty = 4;\n",
                "        for (int round = 1; round <= 3; round++) {\n",
                "            int total = netPrice(2500, qty);\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        )
        .expect("write java file");

        let mut editor = Editor::new();
        editor.open_file(&file).expect("open file");
        {
            let state = &mut editor.dap_manager.state;
            state.session_active = true;
            state.is_running = false;
            state.stopped_thread = Some(1);
            state.execution_file = Some(file.clone());
            state.execution_line = Some(10); // `int total = netPrice(2500, qty);`
            state.scopes = vec![DapScope {
                name: "Locals".to_string(),
                variables_reference: 11,
                expensive: false,
            }];
            state.variables.insert(
                11,
                vec![
                    DapVariable {
                        name: "qty".to_string(),
                        value: "4".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                    DapVariable {
                        name: "round".to_string(),
                        value: "1".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                ],
            );
        }

        editor.refresh_debug_inline_values();
        let rope = editor.buffer().rope().clone();
        let mut lines_with_values: Vec<usize> = editor
            .decorations
            .iter_all()
            .filter(|(_, d)| d.source == DecorationSource::DebugValue)
            .map(|(_, d)| match d.placement {
                DecorationPlacement::EndOfLine { char_offset } => {
                    rope.char_to_line(char_offset) + 1
                }
                _ => panic!("inline debug values sit at the end of a line"),
            })
            .collect();
        lines_with_values.sort_unstable();
        assert_eq!(
            lines_with_values,
            vec![8, 9, 10],
            "`qty` in netPrice (lines 2 and 3) belongs to another frame"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inline_debug_values_include_this_fields_and_beat_code_lens_priority() {
        use crate::editor::decoration::DecorationSource;

        let mut editor = Editor::with_content(
            "class CalculatorTest {
    int factor = 2;
    void addsNumbers() {
        int left = 3 * factor;
        int right = this.factor + 2;
        int sum = left + right;
    }
}
",
        );
        editor
            .buffer_mut()
            .set_file_path("/proj/CalculatorTest.java".to_string());
        {
            let state = &mut editor.dap_manager.state;
            state.session_active = true;
            state.is_running = false;
            state.stopped_thread = Some(1);
            state.execution_file = Some(PathBuf::from("/proj/CalculatorTest.java"));
            state.execution_line = Some(6);
            state.scopes = vec![DapScope {
                name: "Locals".to_string(),
                variables_reference: 1,
                expensive: false,
            }];
            state.variables.insert(
                1,
                vec![
                    DapVariable {
                        name: "this".to_string(),
                        value: "CalculatorTest@1".to_string(),
                        type_: Some("CalculatorTest".to_string()),
                        variables_reference: 99,
                    },
                    DapVariable {
                        name: "left".to_string(),
                        value: "6".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                    DapVariable {
                        name: "right".to_string(),
                        value: "4".to_string(),
                        type_: Some("int".to_string()),
                        variables_reference: 0,
                    },
                ],
            );
            state.variables.insert(
                99,
                vec![DapVariable {
                    name: "factor".to_string(),
                    value: "2".to_string(),
                    type_: Some("int".to_string()),
                    variables_reference: 0,
                }],
            );
        }

        editor.refresh_debug_inline_values();
        let debug_decs: Vec<(String, u8)> = editor
            .decorations
            .iter_all()
            .filter(|(_, d)| d.source == DecorationSource::DebugValue)
            .map(|(_, d)| (d.text.clone(), d.priority))
            .collect();
        assert!(
            debug_decs
                .iter()
                .any(|(t, p)| t.contains("left = 6") && t.contains("factor = 2") && *p < 10),
            "expected bare instance field `factor = 2` and priority < CodeLens(10), got: {debug_decs:?}"
        );
        assert!(
            debug_decs
                .iter()
                .any(|(t, _)| t.contains("right = 4") && t.contains("this.factor = 2")),
            "expected `this.factor = 2` on line 5, got: {debug_decs:?}"
        );
    }

    #[test]
    fn debug_state_renders_deadlocks_step_targets_watchpoints_and_virtual_sources() {
        let mut editor = Editor::with_content(
            "class Main {}
",
        );
        {
            let state = &mut editor.dap_manager.state;
            state.session_active = true;
            state.is_running = false;
            state.stopped_thread = Some(1);
            state.stop_reason = Some("breakpoint".to_string());
            state.threads = vec![DapThread {
                id: 1,
                name: "worker-1".to_string(),
                status: Some("MONITOR".to_string()),
                suspended: Some(false),
                contended_monitor: Some("java.lang.Object@1".to_string()),
                owned_monitors_count: Some(1),
                deadlocked: Some(true),
            }];
            state.deadlocks = vec![crate::dap::types::DapThreadDeadlock {
                thread_ids: vec![1, 2],
                thread_names: vec!["worker-1".into(), "worker-2".into()],
                description: "Deadlock cycle: worker-1 -> worker-2 -> worker-1".into(),
            }];
            state.step_in_targets = vec![crate::dap::types::DapStepInTarget {
                id: 3,
                label: "helper()".into(),
                line: Some(12),
                column: Some(9),
            }];
            state
                .data_watchpoints
                .push(crate::dap::state::DataWatchpointState {
                    data_id: "field:Counter#value".into(),
                    target: "Counter.value".into(),
                    description: "Counter.value".into(),
                    access_type: "write".into(),
                    condition: None,
                    hit_condition: None,
                    verified: true,
                });
            state.stack_frames = vec![DapStackFrame {
                id: 10,
                name: "java.util.ArrayList.add".into(),
                source: Some(DapSourceResponse {
                    name: Some("ArrayList.java".into()),
                    path: None,
                    source_reference: Some(42),
                }),
                line: 2,
                column: 1,
                can_restart: None,
                presentation_hint: None,
            }];
            state.update_execution_position();
        }

        let snapshot = editor.format_debug_state_snapshot(10);
        assert!(snapshot.contains("Deadlocks (1):"));
        assert!(snapshot.contains("Deadlock cycle: worker-1 -> worker-2 -> worker-1"));
        assert!(snapshot.contains("DEADLOCKED, MONITOR, waiting on java.lang.Object@1"));
        assert!(snapshot.contains("Step-In Targets (1):"));
        assert!(snapshot.contains("[3] helper()"));
        assert!(snapshot.contains("Watchpoints (1):"));
        assert!(snapshot.contains("Counter.value [write] (verified)"));

        // Opening a virtual debug source via DAP `source` creates a read-only scratch
        // buffer and matches `execution_line_in_current_buffer()`.
        editor.open_virtual_debug_source(
            "ArrayList.java",
            "package java.util;
public class ArrayList {}
",
            2,
        );
        assert!(editor.buffer().is_scratch());
        assert!(editor.buffer().is_read_only());
        assert_eq!(editor.buffer().cursor().line(), 1);
        assert_eq!(editor.execution_line_in_current_buffer(), Some(2));

        // Watchpoint list & remove tools work without needing a live adapter.
        match editor.execute_debug_tool("debug_watchpoint", &serde_json::json!({"action": "list"}))
        {
            ToolResult::Success(msg) => assert!(msg.contains("Counter.value [write]")),
            other => panic!("expected Success, got {other:?}"),
        }
        match editor.execute_debug_tool(
            "debug_watchpoint",
            &serde_json::json!({"action": "remove", "target": "Counter.value"}),
        ) {
            ToolResult::Success(msg) => assert!(msg.contains("Removed watchpoint")),
            other => panic!("expected Success, got {other:?}"),
        }
        assert!(editor.dap_manager.state.data_watchpoints.is_empty());
    }

    #[test]
    fn test_watch_option_defaults_false_and_toggles_via_command_and_set() {
        let mut editor = Editor::with_content("class CalcTest {}\n");
        assert!(!editor.options.test_watch);

        let _ = execute_command(&mut editor, "TestWatch");
        assert!(editor.options.test_watch);

        let _ = execute_command(&mut editor, "TestWatch off");
        assert!(!editor.options.test_watch);

        let _ = execute_command(&mut editor, "set test_watch");
        assert!(editor.options.test_watch);

        let _ = execute_command(&mut editor, "set notest_watch");
        assert!(!editor.options.test_watch);
    }

    #[test]
    fn inline_test_decorations_paint_passed_and_failed_badges() {
        use crate::editor::decoration::DecorationSource;

        let mut editor = Editor::with_content(
            "class CalcTest {\n    @Test\n    void adds() {}\n    @Test\n    void fails() {}\n}\n",
        );
        let envelope = serde_json::json!({
            "schema": "hyperion.testResult/v1",
            "tests": [
                {
                    "name": "adds",
                    "line": 2,
                    "status": "passed",
                    "durationMs": 4
                },
                {
                    "name": "fails",
                    "line": 4,
                    "status": "failed",
                    "durationMs": 7,
                    "failureMessage": "expected 4 but got 5"
                }
            ]
        });

        editor.apply_inline_test_decorations_from_envelope(&envelope);
        let line2 = editor.decorations.eol_for_line(2);
        let line4 = editor.decorations.eol_for_line(4);
        assert!(
            line2
                .iter()
                .any(|d| d.source == DecorationSource::TestResult && d.text.contains("✓ 4ms")),
            "expected green pass badge on line 2, got {line2:?}"
        );
        assert!(
            line4
                .iter()
                .any(|d| d.source == DecorationSource::TestResult
                    && d.text.contains("✗ expected 4 but got 5")),
            "expected red fail badge on line 4, got {line4:?}"
        );
    }

    #[test]
    fn change_signature_arg_parser_handles_inspect_and_edits() {
        use crate::editor::launch_flow::console_nav::parse_change_signature_args;

        let inspect = parse_change_signature_args("").unwrap();
        assert_eq!(inspect["action"], "inspect");

        let edited = parse_change_signature_args(
            "rename=compute return=long reorder=1,0 remove=2 add=String:tag=\"ok\"",
        )
        .unwrap();
        assert_eq!(edited["newName"], "compute");
        assert_eq!(edited["newReturnType"], "long");
        assert_eq!(edited["reorderParameters"], serde_json::json!([1, 0]));
        assert_eq!(edited["removeParameters"], serde_json::json!([2]));
        assert_eq!(edited["apply"], serde_json::json!(true));
        let added = edited["addParameters"].as_array().unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0]["type"], "String");
        assert_eq!(added[0]["name"], "tag");
        assert_eq!(added[0]["defaultValue"], "\"ok\"");
    }

    #[test]
    fn verify_change_and_time_travel_commands_work_without_active_session() {
        let mut editor = Editor::with_content("fn main() {}\n");

        match editor.execute_debug_tool("verify_change", &serde_json::json!({})) {
            ToolResult::Success(msg) => {
                assert!(msg.contains("Verified"), "unexpected verify_change: {msg}");
            }
            ToolResult::Error(e) => panic!("expected verify_change success, got: {e}"),
        }

        match editor.execute_debug_tool("debug_trace", &serde_json::json!({"action": "list"})) {
            ToolResult::Error(e) => assert!(e.contains("No active debug session")),
            ToolResult::Success(s) => panic!("expected error without session, got: {s}"),
        }

        for cmd in [
            "VerifyChange",
            "DebugStepBack",
            "DebugReverseContinue",
            "DebugTrace",
            "DebugRuntimeInfo",
            "DebugStepInPicker",
            "DebugWatchpointCursor",
        ] {
            let res = execute_command(&mut editor, cmd);
            if let crate::command_result::CommandResult::Error(err) = &res {
                assert!(
                    !err.error.contains("Unknown command"),
                    "command :{cmd} was not registered: {err:?}"
                );
            }
        }
    }

    #[test]
    fn dap_capabilities_deserializes_supports_step_back() {
        use crate::dap::types::DapCapabilities;

        let caps: DapCapabilities = serde_json::from_value(serde_json::json!({
            "supportsStepBack": true,
            "supportsRestartFrame": true,
            "supportsDataBreakpoints": true
        }))
        .unwrap();
        assert!(caps.supports_step_back);
        assert!(caps.supports_restart_frame);
        assert!(caps.supports_data_breakpoints);
    }
}
