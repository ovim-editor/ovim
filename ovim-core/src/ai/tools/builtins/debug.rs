//! Built-in live debugger tool definitions (`debug_*`).
//!
//! These tools expose Ovim's open-standard DAP debugger and capability-gated
//! Hot Code Replace (`redefineClasses`) to AI agents so they can set
//! breakpoints, step through live execution, inspect/mutate variables,
//! evaluate expressions, and hot-swap fixes without restarting the debuggee.

use crate::ai::scope::RequiredScope;
use crate::ai::tools::{ParamType, SideEffect, StringEnum, ToolDefinition, ToolParam};
use crate::ai::types::FileScope;

fn string_enum(values: &[&str]) -> ParamType {
    ParamType::StringEnum(
        StringEnum::new(values.iter().copied()).expect("static debug tool enum must be valid"),
    )
}

pub(super) fn debug_state_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_state".to_string(),
        description: "Inspect the current live debug session: session status (inactive/running/stopped),             adapter capabilities (setVariable, redefineClasses, logpoints, hit conditions),             auto-reload setting, stopped location, threads, stack trace, local variables, watches,             breakpoints, and recent debug console output."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![ToolParam {
            name: "tail_lines".to_string(),
            param_type: ParamType::Integer,
            required: false,
            description: "Number of recent debug console output lines to include (default 25, max 200)."
                .to_string(),
        }],
    }
}

pub(super) fn debug_breakpoint_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_breakpoint".to_string(),
        description: "Set, remove, toggle, or clear debugger breakpoints and immediately sync them             with any active debug session. Supports conditional breakpoints, hit counts, and logpoints."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Navigation,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "action".to_string(),
                param_type: string_enum(&["set", "remove", "toggle", "clear_all"]),
                required: true,
                description: "Breakpoint action: 'set', 'remove', 'toggle', or 'clear_all'."
                    .to_string(),
            },
            ToolParam {
                name: "path".to_string(),
                param_type: ParamType::FilePath,
                required: false,
                description: "Project-relative or absolute file path (defaults to current buffer; ignored for clear_all)."
                    .to_string(),
            },
            ToolParam {
                name: "line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "1-based line number (required for set/remove/toggle)."
                    .to_string(),
            },
            ToolParam {
                name: "condition".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional boolean expression for conditional breakpoints (used with action='set')."
                    .to_string(),
            },
            ToolParam {
                name: "hit_condition".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional hit-count condition such as '5', '>=3', or '%2' (used with action='set')."
                    .to_string(),
            },
            ToolParam {
                name: "log_message".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional logpoint template with {expression} interpolation; logs without pausing (used with action='set')."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_start_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_start".to_string(),
        description: "Start debugging the runnable main method or test at the given file/line             (or current cursor position) using the project's configured DAP adapter."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "path".to_string(),
                param_type: ParamType::FilePath,
                required: false,
                description: "Optional file path to open before resolving the debug target."
                    .to_string(),
            },
            ToolParam {
                name: "line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "Optional 1-based line number of the main method or test to debug."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_stop_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_stop".to_string(),
        description: "Stop the active debug session and terminate any launched debuggee."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![],
    }
}

pub(super) fn debug_step_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_step".to_string(),
        description: "Control execution in an active debug session ('continue', 'pause', 'step_over', 'step_in', 'step_out', 'run_to_cursor', 'restart_frame', or 'select_frame') and wait briefly for the next stop so the updated stack trace and local variables are returned directly."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "action".to_string(),
                param_type: string_enum(&[
                    "continue",
                    "pause",
                    "step_over",
                    "step_in",
                    "step_out",
                    "step_back",
                    "reverse_continue",
                    "run_to_cursor",
                    "restart_frame",
                    "select_frame",
                ]),
                required: true,
                description: "Execution control action.".to_string(),
            },
            ToolParam {
                name: "frame_index".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "0-based stack frame index (required for 'select_frame', optional for 'restart_frame')."
                    .to_string(),
            },
            ToolParam {
                name: "target_id".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Optional Smart Step Into target ID from `stepInTargets` (for action='step_in')."
                    .to_string(),
            },
            ToolParam {
                name: "path".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Source file path for action='run_to_cursor' (defaults to the current buffer)."
                    .to_string(),
            },
            ToolParam {
                name: "line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "1-based target line number for action='run_to_cursor'."
                    .to_string(),
            },
            ToolParam {
                name: "wait_ms".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Milliseconds to wait for the debuggee to stop after stepping/continuing (default 2000, max 10000)."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_eval_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_eval".to_string(),
        description: "Evaluate an expression in the currently stopped debug frame via standard DAP             `evaluate` and return its live value and runtime type."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "expression".to_string(),
                param_type: ParamType::String,
                required: true,
                description: "Expression to evaluate in the stopped stack frame.".to_string(),
            },
            ToolParam {
                name: "frame_index".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Optional 0-based stack frame index (defaults to the selected frame)."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_set_variable_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_set_variable".to_string(),
        description: "Mutate a variable in the currently stopped frame via standard DAP             `setVariable` (requires adapter capability `supportsSetVariable`)."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "name".to_string(),
                param_type: ParamType::String,
                required: true,
                description: "Variable name visible in the current frame.".to_string(),
            },
            ToolParam {
                name: "value".to_string(),
                param_type: ParamType::String,
                required: true,
                description: "New value expression/literal (e.g. '42', '\"hello\"', 'true', 'null')."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_reload_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_reload".to_string(),
        description: "Trigger Hot Code Replace (`redefineClasses`) to compile and hot-swap             modified source files into the live running debuggee without restarting             (requires adapter capability `supportsRedefineClasses`)."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "source_files".to_string(),
                param_type: ParamType::StringArray,
                required: false,
                description: "Optional list of source file paths to compile and hot-swap.                 If omitted or empty, the adapter auto-discovers recently modified files."
                    .to_string(),
            },
            ToolParam {
                name: "restart_frame".to_string(),
                param_type: ParamType::Boolean,
                required: false,
                description: "If true and the debuggee is currently stopped on an adapter supporting `restartFrame`, unwind and re-enter the current stack frame immediately after Hot Code Replace."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn debug_watchpoint_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_watchpoint".to_string(),
        description: "Manage field/data watchpoints via standard DAP `dataBreakpointInfo` and `setDataBreakpoints` (add, remove, clear, or list watchpoints; requires adapter capability `supportsDataBreakpoints`)."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "action".to_string(),
                param_type: string_enum(&["add", "remove", "clear", "list"]),
                required: true,
                description: "Watchpoint action: 'add', 'remove', 'clear', or 'list'.".to_string(),
            },
            ToolParam {
                name: "target".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Field or variable target (e.g. 'com.example.Counter.value', 'this.count', or local variable name; required for 'add' and 'remove')."
                    .to_string(),
            },
            ToolParam {
                name: "access_type".to_string(),
                param_type: string_enum(&["read", "write", "readWrite"]),
                required: false,
                description: "When to break: 'read', 'write' (default), or 'readWrite'."
                    .to_string(),
            },
            ToolParam {
                name: "condition".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional conditional expression for the watchpoint.".to_string(),
            },
            ToolParam {
                name: "hit_condition".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional hit-count condition for the watchpoint.".to_string(),
            },
        ],
    }
}

pub(super) fn debug_trace_def() -> ToolDefinition {
    ToolDefinition {
        name: "debug_trace".to_string(),
        description: "Inspect or scrub the active debugger's flight-recorder execution trace (`executionTrace`) or query live JVM/runtime telemetry (`runtimeInfo`: loaded classes, threads, lock contention, deadlocks)."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: true,
            network: false,
        },
        side_effect: SideEffect::External,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "action".to_string(),
                param_type: string_enum(&["list", "inspect", "jump", "clear", "runtime_info"]),
                required: false,
                description: "Trace or runtime query action (default 'list').".to_string(),
            },
            ToolParam {
                name: "index".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "0-based recorded stop index (for action='inspect' or 'jump')."
                    .to_string(),
            },
            ToolParam {
                name: "limit".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Maximum entries or classes to return (default 25).".to_string(),
            },
            ToolParam {
                name: "prefix".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional class-name prefix filter for action='runtime_info'."
                    .to_string(),
            },
        ],
    }
}

pub(super) fn verify_change_def() -> ToolDefinition {
    ToolDefinition {
        name: "verify_change".to_string(),
        description: "Run a proof-carrying verification pass over the current buffer and workspace: reports LSP diagnostics, latest test run status, and live debugger runtime/deadlock telemetry when a debug session is active."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::Project,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "run_impacted".to_string(),
                param_type: ParamType::Boolean,
                required: false,
                description: "When true, also queue impacted tests via the active LSP if supported."
                    .to_string(),
            },
            ToolParam {
                name: "include_runtime".to_string(),
                param_type: ParamType::Boolean,
                required: false,
                description: "When true (default), include live debugger runtime telemetry if a DAP session is active."
                    .to_string(),
            },
        ],
    }
}
