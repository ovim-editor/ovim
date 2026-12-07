//! Built-in AI tool registry, execution context, and dispatch.

mod debug;
mod definitions;
mod diagnostics;
mod files;
mod strok;
mod workspace;

#[cfg(test)]
mod tests;

pub(crate) use definitions::{
    apply_patch_at_path_def, create_file_def, delete_lines_def, edit_range_def,
    explain_with_codebase_def, insert_lines_def, open_file_def, restore_file_def, select_text_def,
    snapshot_file_def, write_file_at_path_def,
};

use debug::{
    debug_breakpoint_def, debug_eval_def, debug_reload_def, debug_set_variable_def,
    debug_start_def, debug_state_def, debug_step_def, debug_stop_def, debug_trace_def,
    debug_watchpoint_def, verify_change_def,
};
use definitions::{
    activate_skill_def, bash_def, compact_def, document_symbols_def, goto_definition_def,
    hover_def, record_comprehension_checkpoint_def, view_image_def, web_fetch_def, web_search_def,
};
use diagnostics::{
    handle_read_diagnostics, handle_read_project_diagnostics, read_diagnostics_def,
    read_project_diagnostics_def,
};
use files::{
    handle_list_files, handle_read_file, handle_read_file_at_path, handle_read_selection,
    handle_search_project, list_files_def, read_buffer_def, read_file_at_path_def, read_file_def,
    read_selection_def, search_project_def,
};
use strok::{handle_strok_vector, strok_vector_def};
use workspace::{handle_workspace_context, workspace_context_def};

use super::{ParamType, ToolDefinition, ToolParam, ToolRegistry, ToolResult};
use crate::ai::path_policy::{
    has_parent_traversal, is_path_approved, normalize_path, sensitive_path_reason,
};
use crate::ai::scope::{Capabilities, ScopeContext};
use crate::ai::types::DiagnosticFact;

/// Everything a tool handler needs from the editor (read-only snapshot).
#[derive(Debug, Clone)]
pub struct ToolExecutionContext {
    /// Snapshot of the visible editor buffer. Read-only "current file" tools
    /// use these fields even when the chat has a different pinned target.
    pub visible_buffer_content: String,
    pub visible_file_path: Option<String>,
    pub visible_buffer_revision: usize,
    pub visible_cursor: (usize, usize),
    pub visible_diagnostics: Vec<DiagnosticFact>,
    pub visible_current_file: Option<std::path::PathBuf>,
    /// Snapshot of the pinned chat target. These legacy names remain the
    /// mutation/default-target context used by editor-side tool execution.
    pub buffer_content: String,
    pub file_path: Option<String>,
    /// Monotonic revision of the active editor buffer.
    pub buffer_revision: usize,
    pub cursor: (usize, usize),
    /// (start_line, start_col, end_line, end_col) — 0-indexed.
    pub selection: Option<(usize, usize, usize, usize)>,
    pub diagnostics: Vec<DiagnosticFact>,
    /// Project diagnostics grouped by file path (relative to project root when possible).
    pub project_diagnostics: Vec<ProjectDiagnosticFile>,
    /// Latest editor test run, including live output when still running.
    pub latest_test_run: Option<crate::editor::TestRun>,
    pub scope_context: ScopeContext,
    pub capabilities: Capabilities,
    /// Session-approved path roots (outside-project and/or sensitive overrides).
    pub approved_path_roots: Vec<std::path::PathBuf>,
    /// Whether the active chat explicitly bypasses interactive path approvals.
    /// Scope and traversal checks still apply before tool execution.
    pub bypass_path_approvals: bool,
    /// Contents of all open buffers, keyed by canonical path.
    /// Used by `read_file_at_path` to read from in-memory buffers
    /// instead of disk (which may be stale after edits).
    pub open_buffers: std::collections::HashMap<std::path::PathBuf, String>,
    /// Revisions for the corresponding in-memory buffers. Disk-only files have
    /// no buffer revision.
    pub open_buffer_revisions: std::collections::HashMap<std::path::PathBuf, usize>,
    /// Concise editor state used by workspace-level orientation tools.
    pub open_buffer_states: Vec<OpenBufferState>,
    /// Whether LSP support is enabled for this editor instance.
    pub lsp_enabled: bool,
    /// Active language-server IDs, captured without blocking on health checks.
    pub lsp_languages: Vec<String>,
    /// Current user-facing LSP status, when one is available.
    pub lsp_status: String,
}

#[derive(Debug, Clone)]
pub struct OpenBufferState {
    /// Stable editor identity. Unlike an index, this does not change when
    /// another buffer closes.
    pub buffer_id: u64,
    pub path: String,
    pub unnamed: bool,
    pub modified: bool,
    pub revision: usize,
    pub visible: bool,
    pub chat_target: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectDiagnosticFile {
    pub path: String,
    pub diagnostics: Vec<DiagnosticFact>,
    /// Current revision of the corresponding open buffer, if any.
    pub buffer_revision: Option<usize>,
    /// LSP document versions attached to the contributing diagnostics.
    /// Empty means the server published unversioned diagnostics.
    pub lsp_versions: Vec<i32>,
}

/// Register all built-in tools into the registry.
pub fn register_builtins(registry: &mut ToolRegistry) {
    // Read tools
    registry.register(compact_def());
    registry.register(activate_skill_def());
    registry.register(read_file_def());
    registry.register(read_buffer_def());
    registry.register_editor_bridge(workspace_context_def(), super::EditorBridgeTool::Context);
    registry.register_editor_bridge(
        super::custom_diff::read_diff_definition(),
        super::EditorBridgeTool::ReadDiff,
    );
    registry.register_editor_bridge(
        super::custom_diff::show_custom_diff_definition(),
        super::EditorBridgeTool::ShowCustomDiff,
    );
    registry.register(read_file_at_path_def());
    registry.register(view_image_def());
    registry.register(read_selection_def());
    registry.register(read_diagnostics_def());
    registry.register(read_project_diagnostics_def());
    registry.register(search_project_def());
    registry.register(list_files_def());
    registry.register(web_search_def());
    registry.register(web_fetch_def());
    registry.register(strok_vector_def());
    // LSP tools (dispatched via execute_lsp_tool — always allowed with file scope)
    registry.register(document_symbols_def());
    registry.register(hover_def());
    registry.register(goto_definition_def());
    // Navigation tools (dispatched via execute_navigation_tool — always allowed)
    registry.register_editor_bridge(open_file_def(), super::EditorBridgeTool::OpenFile);
    registry.register(select_text_def());
    registry.register_editor_bridge(
        explain_with_codebase_def(),
        super::EditorBridgeTool::Explain,
    );
    registry.register(record_comprehension_checkpoint_def());
    // Live debugger tools (dispatched via execute_debug_tool)
    registry.register_editor_bridge(debug_state_def(), super::EditorBridgeTool::DebugState);
    registry.register_editor_bridge(
        debug_breakpoint_def(),
        super::EditorBridgeTool::DebugBreakpoint,
    );
    registry.register_editor_bridge(debug_start_def(), super::EditorBridgeTool::DebugStart);
    registry.register_editor_bridge(debug_stop_def(), super::EditorBridgeTool::DebugStop);
    registry.register_editor_bridge(debug_step_def(), super::EditorBridgeTool::DebugStep);
    registry.register_editor_bridge(debug_eval_def(), super::EditorBridgeTool::DebugEval);
    registry.register_editor_bridge(
        debug_set_variable_def(),
        super::EditorBridgeTool::DebugSetVariable,
    );
    registry.register_editor_bridge(debug_reload_def(), super::EditorBridgeTool::DebugReload);
    registry.register_editor_bridge(
        debug_watchpoint_def(),
        super::EditorBridgeTool::DebugWatchpoint,
    );
    registry.register_editor_bridge(debug_trace_def(), super::EditorBridgeTool::DebugTrace);
    registry.register_editor_bridge(verify_change_def(), super::EditorBridgeTool::VerifyChange);
    // External tools (dispatched via execute_external_tool)
    registry.register(bash_def());
    // Mutation tools (dispatched via execute_mutation_tool, not execute_builtin)
    registry.register(with_expected_revision(edit_range_def()));
    registry.register(with_expected_revision(insert_lines_def()));
    registry.register(with_expected_revision(delete_lines_def()));
    registry.register(with_expected_revision(write_file_at_path_def()));
    registry.register(with_expected_revision(create_file_def()));
    registry.register(with_expected_revision(apply_patch_at_path_def()));
    registry.register(snapshot_file_def());
    registry.register(with_expected_revision(restore_file_def()));
}

fn with_expected_revision(mut definition: ToolDefinition) -> ToolDefinition {
    definition.parameters.push(ToolParam {
        name: "expected_revision".to_string(),
        param_type: ParamType::Integer,
        required: true,
        description: "Buffer revision returned by the read this edit is based on. The edit is rejected if the buffer has advanced. Use 0 when creating a new file."
            .to_string(),
    });
    definition
}

/// Dispatch a built-in tool call by name.
///
/// Only handles read-only tools. Mutation tools (`edit_range`, `insert_lines`,
/// `delete_lines`) are dispatched via `execute_mutation_tool` which has `&mut Editor`.
pub fn execute_builtin(
    name: &str,
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    match name {
        "compact" => ToolResult::Error(
            "'compact' must be dispatched by the editor so it can checkpoint conversation context"
                .to_string(),
        ),
        "activate_skill" => ToolResult::Error(
            "'activate_skill' must be dispatched by the editor so it can use the discovered skill catalog"
                .to_string(),
        ),
        "record_comprehension_checkpoint" => ToolResult::Error(
            "'record_comprehension_checkpoint' must be dispatched by the editor so it can bind the checkpoint to repository state"
                .to_string(),
        ),
        "read_file" => handle_read_file(args, ctx),
        "read_buffer" => ToolResult::Error(
            "'read_buffer' must be dispatched by the editor so unnamed content remains behind its approval boundary"
                .to_string(),
        ),
        "workspace_context" => handle_workspace_context(args, ctx),
        "read_diff" | "show_custom_diff" => ToolResult::Error(format!(
            "'{name}' must be dispatched by the editor so the review can be retained and opened"
        )),
        "read_file_at_path" => handle_read_file_at_path(args, ctx),
        "view_image" => ToolResult::Error(
            "'view_image' must be dispatched by the editor so its image can be attached to the agent response"
                .to_string(),
        ),
        "read_selection" => handle_read_selection(args, ctx),
        "read_diagnostics" => handle_read_diagnostics(args, ctx),
        "read_project_diagnostics" => handle_read_project_diagnostics(args, ctx),
        "search_project" => handle_search_project(args, ctx),
        "list_files" => handle_list_files(args, ctx),
        "web_search" | "web_fetch" => ToolResult::Error(format!(
            "'{name}' is an Ovim web tool — must be dispatched through the Exa client"
        )),
        "strok_vector" => handle_strok_vector(args, ctx),
        "document_symbols" | "hover" | "goto_definition" => ToolResult::Error(format!(
            "'{name}' is an LSP tool — must be dispatched via execute_lsp_tool"
        )),
        "explain_with_codebase" => ToolResult::Error(
            "'explain_with_codebase' is an interactive navigation tool — must be dispatched by the editor"
                .to_string(),
        ),
        "debug_state"
        | "debug_breakpoint"
        | "debug_start"
        | "debug_stop"
        | "debug_step"
        | "debug_eval"
        | "debug_set_variable"
        | "debug_reload"
        | "debug_watchpoint"
        | "debug_trace"
        | "verify_change" => ToolResult::Error(format!(
            "'{name}' is a debugger/verification tool — must be dispatched via execute_debug_tool"
        )),
        "bash" => ToolResult::Error(format!(
            "'{name}' is an external tool — must be dispatched via execute_external_tool"
        )),
        "edit_range"
        | "insert_lines"
        | "delete_lines"
        | "write_file_at_path"
        | "create_file"
        | "apply_patch_at_path"
        | "snapshot_file"
        | "restore_file" => ToolResult::Error(format!(
            "'{name}' is a mutation tool — must be dispatched via execute_mutation_tool"
        )),
        _ => ToolResult::Error(format!("unknown built-in tool: {name}")),
    }
}

pub(super) fn resolve_project_root(
    ctx: &ToolExecutionContext,
) -> Result<std::path::PathBuf, ToolResult> {
    ctx.scope_context.project_root.clone().ok_or_else(|| {
        ToolResult::Error(
            "No project root detected (no .git directory found). \
                 Project-level tools require a git repository."
                .to_string(),
        )
    })
}

pub(super) fn ensure_non_sensitive_or_approved(
    path: &std::path::Path,
    ctx: &ToolExecutionContext,
) -> Result<(), ToolResult> {
    if let Some(reason) = sensitive_path_reason(path) {
        if !ctx.bypass_path_approvals && !is_path_approved(path, &ctx.approved_path_roots) {
            return Err(ToolResult::Error(format!(
                "Access blocked: {} ({})",
                path.display(),
                reason
            )));
        }
    }
    Ok(())
}

pub(super) fn resolve_project_relative_path(
    rel_path: &str,
    ctx: &ToolExecutionContext,
) -> Result<(std::path::PathBuf, std::path::PathBuf), ToolResult> {
    if rel_path.is_empty() {
        return Err(ToolResult::Error(
            "'path' parameter is required and must be non-empty".to_string(),
        ));
    }

    let project_root = resolve_project_root(ctx)?;
    let rel = std::path::Path::new(rel_path);
    if has_parent_traversal(rel) {
        return Err(ToolResult::Error(
            "path traversal (..) not allowed".to_string(),
        ));
    }

    let candidate = project_root.join(rel);
    let normalized = normalize_path(&candidate);
    let root_normalized = normalize_path(&project_root);
    if !normalized.starts_with(&root_normalized) {
        return Err(ToolResult::Error(
            "path is outside project root".to_string(),
        ));
    }

    if let Err(err) = ctx
        .capabilities
        .validate_path(&normalized, &ctx.scope_context)
    {
        return Err(ToolResult::Error(err.to_string()));
    }
    ensure_non_sensitive_or_approved(&normalized, ctx)?;

    Ok((normalized, root_normalized))
}
