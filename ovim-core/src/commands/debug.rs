//! Debugger commands: `:debug {subcommand}`, `:eval` and the `:Debug*`
//! panel, watch and breakpoint commands.

use super::Ex;
use crate::command_result::{err, ok, ok_silent, CommandResult};
use crate::dap::PendingDebugAction;
use crate::editor::{BreakpointExtra, Editor};

const DEBUG_USAGE: &str = "Usage: :debug [start [cmd]|run|last|config|stop|continue|pause|next|stepin|stepintarget|stepinpicker|stepout|back|rcontinue|trace|runtime|until|drop|breakpoint|watchpoint|wpcursor|panels|console|reload]";

fn step(editor: &mut Editor, action: PendingDebugAction, message: &'static str) -> CommandResult {
    editor.dap_manager_mut().queue(action);
    ok(message)
}

/// `:debug {subcommand}`: launch, step and inspect. The launch
/// subcommands are the `:Run*` / `:Debug*` table commands under another
/// name.
pub(super) fn debug(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let same_as = match ex.args {
        "run" => "Run",
        // Same path as F5: resolve what is at the cursor (or fall back to
        // configurations), build, launch, attach.
        "start" => "Debug",
        "last" | "restart" => "RunLast",
        "config" | "pick" => "DebugConfig",
        "console" => "RunConsole",
        _ => "",
    };
    if !same_as.is_empty() {
        return super::run_line(editor, same_as);
    }
    // These handlers also serve `:DebugTrace`, `:DebugRuntimeInfo` and
    // `:DebugReload`, so they receive only the words after the subcommand.
    let (name, rest) = split_subcommand(ex.args);
    let sub = Ex { args: rest, ..*ex };
    match name {
        "trace" => return trace(editor, &sub),
        "runtime" | "runtimeinfo" => return runtime_info(editor, &sub),
        "reload" | "hcr" => return reload(editor, &sub),
        _ => {}
    }
    match ex.args {
        "breakpoint" | "bp" => {
            editor.toggle_breakpoint();
            ok("Breakpoint toggled")
        }
        "panels" => {
            editor.toggle_debug_panels();
            ok_silent()
        }
        "continue" | "c" => step(editor, PendingDebugAction::Continue, "Continue"),
        "next" | "n" | "step" => step(editor, PendingDebugAction::StepOver, "Step over"),
        "stepin" | "si" => step(editor, PendingDebugAction::StepIn, "Step in"),
        "stepout" | "so" => step(editor, PendingDebugAction::StepOut, "Step out"),
        "back" | "stepback" => step_back(editor, ex),
        "rcontinue" | "reversecontinue" => reverse_continue(editor, ex),
        "pause" => pause(editor, ex),
        "until" | "runtocursor" => run_to_cursor(editor, ex),
        "stepintarget" | "smartstep" => step_in_target(editor, ex),
        "stepinpicker" => step_in_picker(editor, ex),
        "watchpoint" | "wp" => watchpoint(editor, ex),
        "wpcursor" => watchpoint_cursor(editor, ex),
        "drop" | "dropframe" | "restartframe" => restart_frame(editor, ex),
        "stop" if editor.launch_stop() => ok("Stopping"),
        "stop" => ok_silent(),
        "" => ok(DEBUG_USAGE),
        other if other.starts_with("stepintarget ") || other.starts_with("smartstep ") => {
            let rest = other.split_once(' ').map(|(_, r)| r).unwrap_or("");
            let sub = Ex { args: rest, ..*ex };
            step_in_target(editor, &sub)
        }
        other if other.starts_with("watchpoint ") || other.starts_with("wp ") => {
            let rest = other.split_once(' ').map(|(_, r)| r).unwrap_or("");
            let sub = Ex { args: rest, ..*ex };
            watchpoint(editor, &sub)
        }
        other => match other.strip_prefix("start ") {
            // :debug start <adapter> [args...] — the F5 flow, custom adapter.
            Some(rest) => {
                let mut parts = rest.split_whitespace();
                let command = parts.next().unwrap_or_default().to_string();
                let args: Vec<String> = parts.map(String::from).collect();
                editor
                    .launch_at_cursor_with(crate::launch::LaunchMode::Debug, Some((command, args)));
                ok_silent()
            }
            None => err(format!(
                "Unknown debug subcommand: '{other}'. {}",
                DEBUG_USAGE.replace("Usage: :debug [start [cmd]|", "Usage: :debug [start|")
            )),
        },
    }
}

/// `runtime shop.` as (`runtime`, `shop.`). A subcommand given alone has
/// no arguments.
fn split_subcommand(args: &str) -> (&str, &str) {
    match args.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (args, ""),
    }
}

/// `:eval {expression}`: evaluate in the stopped frame.
pub(super) fn eval(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if ex.args.is_empty() {
        return err("Usage: :eval <expression>");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::Evaluate {
            expression: ex.args.to_string(),
        });
    ok("Evaluating...")
}

pub(super) fn focus_panel(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    editor.focus_debug_panel();
    ok_silent()
}

/// `:DebugWatch {expression}`.
pub(super) fn watch(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if ex.args.is_empty() {
        return err("Usage: :DebugWatch <expression>");
    }
    editor.add_watch(ex.args.to_string());
    editor.dap_manager_mut().state.panels_visible = true;
    ok(format!("Watching {}", ex.args))
}

/// `:DebugUnwatch [number|expression]` (default: the last watch).
pub(super) fn unwatch(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let what = ex.args;
    let watches = &editor.debug_state().watches;
    let index = if what.is_empty() {
        watches.len().checked_sub(1)
    } else if let Ok(n) = what.parse::<usize>() {
        n.checked_sub(1).filter(|i| *i < watches.len())
    } else {
        watches.iter().position(|w| w.expression == what)
    };
    match index {
        Some(index) => {
            editor.remove_watch(index);
            ok("Watch removed")
        }
        None => err("No such watch (use :DebugUnwatch <number|expression>)"),
    }
}

/// `:DebugBreakpoints [list|on|off|clear]`.
pub(super) fn breakpoints(editor: &mut Editor, ex: &Ex) -> CommandResult {
    match ex.args {
        "" | "list" => {
            editor.focus_debug_panel();
            ok_silent()
        }
        "on" | "enable" => {
            editor.set_all_breakpoints_enabled(true);
            ok("All breakpoints enabled")
        }
        "off" | "disable" => {
            editor.set_all_breakpoints_enabled(false);
            ok("All breakpoints disabled")
        }
        "clear" => {
            editor.clear_all_breakpoints();
            ok("All breakpoints removed")
        }
        _ => err("Usage: :DebugBreakpoints [list|on|off|clear]"),
    }
}

/// `:DebugException [filter]`: toggle an exception breakpoint filter.
pub(super) fn exception(editor: &mut Editor, ex: &Ex) -> CommandResult {
    match editor.toggle_exception_filter(ex.args) {
        Ok(()) => ok_silent(),
        Err(message) => err(message),
    }
}

/// `:DebugExpand {name}`: toggle a variable in the debug panel.
pub(super) fn expand(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let name = ex.args;
    if name.is_empty() {
        return err("Usage: :DebugExpand <variable_name>");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    let Some(var_ref) = editor
        .debug_state()
        .variables
        .values()
        .flatten()
        .find(|var| var.name == name && var.variables_reference > 0)
        .map(|var| var.variables_reference)
    else {
        return err(format!("Variable '{}' not found or not expandable", name));
    };
    let state = &mut editor.dap_manager_mut().state;
    if !state.expanded_refs.remove(&var_ref) {
        state.expanded_refs.insert(var_ref);
        editor
            .dap_manager_mut()
            .queue(PendingDebugAction::FetchVariables { var_ref });
    }
    editor.mark_dirty();
    ok(format!("Toggled expansion of '{}'", name))
}

/// `:DebugLogpoint {message}`: log instead of stopping at the cursor line.
pub(super) fn logpoint(editor: &mut Editor, ex: &Ex) -> CommandResult {
    ok(editor.set_cursor_breakpoint_extra(BreakpointExtra::Logpoint, ex.args))
}

/// `:DebugHitCount {n|>n|%n}`: stop only when the hit count matches.
pub(super) fn hit_count(editor: &mut Editor, ex: &Ex) -> CommandResult {
    ok(editor.set_cursor_breakpoint_extra(BreakpointExtra::HitCount, ex.args))
}

/// `:DebugCondition [expr]`: a conditional breakpoint at the cursor; no
/// expression removes the condition.
pub(super) fn condition(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if ex.args.is_empty() {
        if let Some(file_path) = editor.buffer().file_path().map(|s| s.to_string()) {
            let line = editor.buffer().cursor().line() as u64 + 1;
            let path = std::path::PathBuf::from(&file_path);
            editor
                .dap_manager_mut()
                .state
                .set_breakpoint_condition(&path, line, None);
        }
    } else {
        editor.toggle_conditional_breakpoint(ex.args.to_string());
    }
    // A live session hears about it right away.
    editor.dap_manager_mut().request_breakpoint_sync();
    ok("Conditional breakpoint set")
}

/// `:DebugSetVar {name} {value}`: mutate a variable in the stopped frame using
/// standard DAP `setVariable` (gated on `supportsSetVariable`).
pub(super) fn set_var(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let trimmed = ex.args.trim();
    let Some((name, value)) = trimmed.split_once(char::is_whitespace) else {
        return err("Usage: :DebugSetVar <name> <value>");
    };
    let value = value.trim();
    if name.is_empty() || value.is_empty() {
        return err("Usage: :DebugSetVar <name> <value>");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    if editor.dap_manager().supports_set_variable() != Some(true) {
        return err("Active debug adapter does not support setVariable");
    }
    let Some(variables_reference) = editor
        .debug_state()
        .variables
        .iter()
        .find_map(|(&var_ref, vars)| vars.iter().any(|v| v.name == name).then_some(var_ref))
    else {
        return err(format!("Variable '{name}' not found in current frame"));
    };
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::SetVariable {
            variables_reference,
            name: name.to_string(),
            value: value.to_string(),
        });
    ok(format!("Setting {name} = {value}..."))
}

/// `:DebugReload [path|%]`: reload modified classes into the live debuggee
/// (Hot Code Replace via `redefineClasses`, gated on `supportsRedefineClasses`).
pub(super) fn reload(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if editor.dap_manager().supports_redefine_classes() != Some(true) {
        return err("Active debug adapter does not support Hot Code Replace");
    }
    let arg = ex.args.trim();
    let source_files = if arg.is_empty() {
        Vec::new()
    } else if arg == "%" {
        match editor.buffer().file_path() {
            Some(path) => vec![path.to_string()],
            None => return err("Current buffer has no file path"),
        }
    } else {
        vec![arg.to_string()]
    };
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::RedefineClasses { source_files });
    ok("Reloading modified classes...")
}

/// `:DebugPause`: suspend a running debuggee thread via standard DAP `pause`.
pub(super) fn pause(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.debug_state().is_running {
        return ok("Debugger is already paused");
    }
    editor.dap_manager_mut().queue(PendingDebugAction::Pause);
    ok("Pausing debuggee...")
}

/// `:DebugRestartFrame [frame_index]`: unwind and re-enter a stack frame via
/// standard DAP `restartFrame` (Drop Frame, gated on `supportsRestartFrame`).
pub(super) fn restart_frame(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    if editor.dap_manager().supports_restart_frame() != Some(true) {
        return err("Active debug adapter does not support Drop Frame (restartFrame)");
    }
    let arg = ex.args.trim();
    let frame_index = if arg.is_empty() || matches!(arg, "drop" | "dropframe" | "restartframe") {
        None
    } else {
        match arg.parse::<usize>() {
            Ok(idx) => {
                if idx >= editor.debug_state().stack_frames.len() {
                    return err(format!(
                        "Frame index {idx} out of range (available frames: {})",
                        editor.debug_state().stack_frames.len()
                    ));
                }
                Some(idx)
            }
            Err(_) => return err("Usage: :DebugRestartFrame [frame_index]"),
        }
    };
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::RestartFrame { frame_index });
    ok("Restarting stack frame...")
}

/// `:DebugRunToCursor`: continue execution until the cursor's file and line.
pub(super) fn run_to_cursor(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    let Some(file_path) = editor.buffer().file_path().map(std::path::PathBuf::from) else {
        return err("Current buffer has no file path");
    };
    let line = editor.buffer().cursor().line() as u64 + 1;
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::RunToCursor {
            path: file_path,
            line,
        });
    ok(format!("Running to line {line}..."))
}

/// `:DebugStepInTarget [id|label]`: Smart Step Into a specific callable target
/// on the current line (`stepInTargets`, gated on `supportsStepInTargetsRequest`).
pub(super) fn step_in_target(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    if editor.dap_manager().supports_step_in_targets() != Some(true) {
        return err("Active debug adapter does not support Smart Step Into (stepInTargets)");
    }
    let arg = ex.args.trim();
    let targets = editor.debug_state().step_in_targets.clone();
    if arg.is_empty() || matches!(arg, "stepintarget" | "smartstep") {
        if targets.is_empty() {
            return ok("No step-in targets on the current line");
        }
        let listing = targets
            .iter()
            .map(|t| format!("[{}] {}", t.id, t.label))
            .collect::<Vec<_>>()
            .join(", ");
        return ok(format!(
            "Step-in targets: {listing} (use :DebugStepInTarget <id|name>)"
        ));
    }
    let chosen = if let Ok(id) = arg.parse::<u64>() {
        targets
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.id, t.label.clone()))
            .or_else(|| Some((id, format!("#{id}"))))
    } else {
        let lower = arg.to_ascii_lowercase();
        targets
            .iter()
            .find(|t| t.label.to_ascii_lowercase().contains(&lower))
            .map(|t| (t.id, t.label.clone()))
    };
    let Some((target_id, label)) = chosen else {
        return err(format!(
            "No step-in target matches '{arg}' (available: {})",
            targets
                .iter()
                .map(|t| format!("[{}] {}", t.id, t.label))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::StepInTarget { target_id });
    ok(format!("Stepping into {label}..."))
}

/// `:DebugWatchpoint [read|write|readWrite] <target>` or `:DebugWatchpoint list|clear|remove <target>`:
/// manage field/data watchpoints via standard DAP `dataBreakpointInfo` + `setDataBreakpoints`.
pub(super) fn watchpoint(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let trimmed = ex.args.trim();
    let trimmed = trimmed
        .strip_prefix("watchpoint")
        .or_else(|| trimmed.strip_prefix("wp"))
        .map(str::trim)
        .unwrap_or(trimmed);

    if trimmed.is_empty() || trimmed == "list" {
        let wps = &editor.debug_state().data_watchpoints;
        if wps.is_empty() {
            return ok(
                "No active watchpoints (Usage: :DebugWatchpoint [read|write|readWrite] <target> | clear | remove <target>)",
            );
        }
        let listing = wps
            .iter()
            .map(|wp| format!("{} [{}]", wp.description, wp.access_type))
            .collect::<Vec<_>>()
            .join(", ");
        return ok(format!("Watchpoints: {listing}"));
    }

    if trimmed == "clear" {
        editor.clear_data_watchpoints();
        return ok("Cleared all watchpoints");
    }

    if let Some(target) = trimmed.strip_prefix("remove ").map(str::trim) {
        if target.is_empty() {
            return err("Usage: :DebugWatchpoint remove <target>");
        }
        if editor.remove_data_watchpoint(target) {
            return ok(format!("Removed watchpoint '{target}'"));
        }
        return err(format!("No active watchpoint matching '{target}'"));
    }

    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if editor.dap_manager().supports_data_breakpoints() != Some(true) {
        return err("Active debug adapter does not support field watchpoints (dataBreakpoints)");
    }

    let mut parts = trimmed.split_whitespace();
    let first = parts.next().unwrap_or_default();
    let (access_type, target) = match first {
        "read" | "write" | "readWrite" => {
            let rest: Vec<&str> = parts.collect();
            if rest.is_empty() {
                return err("Usage: :DebugWatchpoint [read|write|readWrite] <target>");
            }
            (first.to_string(), rest.join(" "))
        }
        _ => ("write".to_string(), trimmed.to_string()),
    };

    let variables_reference = editor
        .debug_state()
        .variables
        .iter()
        .find_map(|(&var_ref, vars)| vars.iter().any(|v| v.name == target).then_some(var_ref));

    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::AddWatchpoint {
            target: target.clone(),
            access_type: access_type.clone(),
            variables_reference,
            condition: None,
            hit_condition: None,
        });
    ok(format!("Adding {access_type} watchpoint on {target}..."))
}

/// `:DebugStepBack`: rewind one execution snapshot via standard DAP `stepBack`
/// (gated on `supportsStepBack`).
pub(super) fn step_back(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    if editor.dap_manager().supports_step_back() != Some(true) {
        return err("Active debug adapter does not support time-travel stepBack");
    }
    editor.dap_manager_mut().queue(PendingDebugAction::StepBack);
    ok("Stepping back in execution trace...")
}

/// `:DebugReverseContinue`: rewind to the previous recorded breakpoint or
/// variable change via standard DAP `reverseContinue` (gated on `supportsStepBack`).
pub(super) fn reverse_continue(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if !editor.is_debug_stopped() {
        return err("Not stopped at a breakpoint");
    }
    if editor.dap_manager().supports_step_back() != Some(true) {
        return err("Active debug adapter does not support reverseContinue");
    }
    editor
        .dap_manager_mut()
        .queue(PendingDebugAction::ReverseContinue);
    ok("Reverse-continuing in execution trace...")
}

/// `:DebugTrace [list|goto <index>|clear|summary]`: inspect or scrub the
/// flight-recorder execution trace via additive DAP `executionTrace`.
pub(super) fn trace(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    if editor.dap_manager().supports_step_back() != Some(true) {
        return err(
            "Active debug adapter does not support execution traces (supportsStepBack=false)",
        );
    }
    let trimmed = ex.args.trim();
    let mut parts = trimmed.split_whitespace();
    let action = parts.next().unwrap_or("list");
    let (req_action, index, limit) = match action {
        "list" | "summary" | "clear" => {
            let lim = parts.next().and_then(|s| s.parse::<usize>().ok());
            (action.to_string(), None, lim)
        }
        "goto" => {
            let Some(idx) = parts.next().and_then(|s| s.parse::<usize>().ok()) else {
                return err("Usage: :DebugTrace goto <0-based snapshot index>");
            };
            ("goto".to_string(), Some(idx), None)
        }
        other => {
            if let Ok(idx) = other.parse::<usize>() {
                ("goto".to_string(), Some(idx), None)
            } else {
                return err(format!(
                    "Usage: :DebugTrace [list|goto <index>|clear|summary] (got '{other}')"
                ));
            }
        }
    };
    match editor.dap_manager().execution_trace_sync(
        req_action.clone(),
        index,
        limit,
        std::time::Duration::from_secs(3),
    ) {
        Ok(body) => {
            let total = body.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            let cursor = body.get("cursor").and_then(|v| v.as_u64());
            let traveling = body
                .get("isTimeTraveling")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if req_action == "list" {
                let pretty =
                    serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
                editor.open_scratch_buffer("DebugTrace", &pretty);
                ok(format!(
                    "Execution trace: {total} snapshot(s){} (opened in DebugTrace buffer)",
                    if traveling {
                        format!(" · time-traveling at #{}", cursor.unwrap_or(0))
                    } else {
                        String::new()
                    }
                ))
            } else if req_action == "clear" {
                ok("Cleared execution trace history")
            } else if req_action == "goto" {
                ok(format!(
                    "Jumped to trace snapshot #{} of {total}",
                    index.unwrap_or(0)
                ))
            } else {
                ok(format!(
                    "Execution trace: {total} snapshot(s), cursor={:?}, timeTraveling={traveling}",
                    cursor
                ))
            }
        }
        Err(e) => err(format!("Execution trace failed: {e}")),
    }
}

/// `:DebugRuntimeInfo [prefix]`: query live JVM loaded classes, contention,
/// deadlocks, and trace depth via additive DAP `runtimeInfo`.
pub(super) fn runtime_info(editor: &mut Editor, ex: &Ex) -> CommandResult {
    if !editor.dap_manager().is_active() {
        return err("No active debug session");
    }
    let prefix = {
        let p = ex.args.trim();
        (!p.is_empty()).then(|| p.to_string())
    };
    match editor.dap_manager().runtime_info_sync(
        prefix,
        Some(100),
        true,
        std::time::Duration::from_secs(3),
    ) {
        Ok(body) => {
            let loaded = body
                .get("totalLoadedClasses")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let deadlocks = body
                .get("deadlocks")
                .and_then(|v| v.as_array())
                .map_or(0, Vec::len);
            let pretty = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
            editor.open_scratch_buffer("DebugRuntimeInfo", &pretty);
            ok(format!(
                "Runtime info: {loaded} loaded class(es), {deadlocks} deadlock(s) (opened in DebugRuntimeInfo buffer)"
            ))
        }
        Err(e) => err(format!("Runtime info failed: {e}")),
    }
}

/// `:DebugStepInPicker`: open fuzzy picker for Smart Step Into (`stepInTargets`).
pub(super) fn step_in_picker(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    match editor.open_debug_step_in_picker() {
        Ok(msg) => ok(msg),
        Err(msg) => err(msg),
    }
}

/// `:DebugWatchpointCursor`: install a write watchpoint on the expression under cursor.
pub(super) fn watchpoint_cursor(editor: &mut Editor, _ex: &Ex) -> CommandResult {
    match editor.add_watchpoint_at_cursor() {
        Ok(msg) => ok(msg),
        Err(msg) => err(msg),
    }
}

#[cfg(test)]
mod tests {
    use crate::command_result::CommandResult;
    use crate::commands::execute_command;
    use crate::editor::Editor;

    fn expect_error(res: CommandResult, expected_substr: &str) {
        match res {
            CommandResult::Error(err) => assert!(
                err.error.contains(expected_substr),
                "expected error containing {expected_substr:?}, got {:?}",
                err.error
            ),
            other => panic!("expected CommandResult::Error, got {other:?}"),
        }
    }

    #[test]
    fn debug_set_var_and_reload_validate_arguments_and_session_state() {
        let mut editor = Editor::with_content("int x = 1;\n");

        expect_error(
            execute_command(&mut editor, "DebugSetVar"),
            "Usage: :DebugSetVar",
        );
        expect_error(
            execute_command(&mut editor, "DebugSetVar x 42"),
            "Not stopped",
        );
        expect_error(
            execute_command(&mut editor, "DebugReload"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "debug hcr"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "DebugPause"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "DebugRestartFrame"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "debug drop"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "DebugRunToCursor"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "debug until"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "DebugStepInTarget"),
            "No active debug session",
        );
        expect_error(
            execute_command(&mut editor, "DebugWatchpoint Counter.value"),
            "No active debug session",
        );
        assert!(matches!(
            execute_command(&mut editor, "DebugWatchpoint list"),
            CommandResult::Success(_)
        ));
    }

    #[test]
    fn a_debug_subcommand_given_alone_has_no_arguments() {
        use super::split_subcommand;

        assert_eq!(split_subcommand("trace"), ("trace", ""));
        assert_eq!(split_subcommand("runtime"), ("runtime", ""));
        assert_eq!(split_subcommand("runtime  shop."), ("runtime", "shop."));
        assert_eq!(split_subcommand("trace goto 3"), ("trace", "goto 3"));
    }

    #[test]
    fn debug_trace_runtime_and_reload_reach_their_handlers() {
        let mut editor = Editor::with_content("int x = 1;\n");

        for command in [
            "debug trace",
            "debug runtime",
            "debug reload",
            "debug trace list",
        ] {
            expect_error(
                execute_command(&mut editor, command),
                "No active debug session",
            );
        }
    }
}
