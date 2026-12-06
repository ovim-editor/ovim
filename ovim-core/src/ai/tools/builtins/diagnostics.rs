//! Built-in diagnostic inspection tools (`read_diagnostics`, `read_project_diagnostics`).

use super::workspace::format_lsp_versions;
use super::{ProjectDiagnosticFile, ToolExecutionContext};
use crate::ai::scope::RequiredScope;
use crate::ai::tools::{ParamType, SideEffect, ToolDefinition, ToolParam, ToolResult};
use crate::ai::types::{DiagnosticFact, FileScope};

// ---------------------------------------------------------------------------
// read_diagnostics
// ---------------------------------------------------------------------------

pub(super) fn read_diagnostics_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_diagnostics".to_string(),
        description:
            "Get compiler errors and warnings for the current file from the language server. \
            Optional path reads diagnostics for a specific project file. \
            Use after making edits to check for introduced errors."
                .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::File,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![ToolParam {
            name: "path".to_string(),
            param_type: ParamType::FilePath,
            required: false,
            description:
                "Optional project file path. If omitted, reads diagnostics for current file."
                    .to_string(),
        }],
    }
}

pub(super) fn handle_read_diagnostics(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    if let Some(path) = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(file) = find_project_diagnostics_file(path, &ctx.project_diagnostics) else {
            return ToolResult::Success(format!("No diagnostics for {}.", path));
        };
        return format_diagnostics_for_file(
            &file.path,
            &file.diagnostics,
            file.buffer_revision,
            &file.lsp_versions,
        );
    }

    let file_label = ctx.visible_file_path.as_deref().unwrap_or("[No Name]");
    let lsp_versions = find_project_diagnostics_file(file_label, &ctx.project_diagnostics)
        .map(|file| file.lsp_versions.as_slice())
        .unwrap_or_default();
    format_diagnostics_for_file(
        file_label,
        &ctx.visible_diagnostics,
        Some(ctx.visible_buffer_revision),
        lsp_versions,
    )
}

pub(super) fn read_project_diagnostics_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_project_diagnostics".to_string(),
        description: "Get diagnostics across project files from the language server. \
            Optional path_prefix filters results to a subpath."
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
                name: "path_prefix".to_string(),
                param_type: ParamType::FilePath,
                required: false,
                description: "Optional relative path prefix to filter diagnostic files."
                    .to_string(),
            },
            ToolParam {
                name: "max_files".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Maximum files to include (default 50, max 200).".to_string(),
            },
        ],
    }
}

pub(super) fn handle_read_project_diagnostics(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    if ctx.project_diagnostics.is_empty() {
        return ToolResult::Success("No diagnostics in project.".to_string());
    }

    let prefix = args
        .get("path_prefix")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| p.replace('\\', "/"));
    let max_files = args
        .get("max_files")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(200))
        .unwrap_or(50);

    let mut files: Vec<&ProjectDiagnosticFile> = ctx
        .project_diagnostics
        .iter()
        .filter(|entry| {
            if let Some(prefix) = prefix.as_deref() {
                entry.path.starts_with(prefix)
            } else {
                true
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));

    if files.is_empty() {
        return ToolResult::Success("No diagnostics in project.".to_string());
    }

    let total_files = files.len();
    if files.len() > max_files {
        files.truncate(max_files);
    }

    let mut total_issues = 0usize;
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for file in &files {
        total_issues += file.diagnostics.len();
        for d in &file.diagnostics {
            match d
                .severity
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "error" => errors += 1,
                "warning" => warnings += 1,
                _ => {}
            }
        }
    }

    let mut output = String::new();
    output.push_str(&format!(
        "Project diagnostics: {} file(s), {} issue(s) [E{} W{}]\n",
        total_files, total_issues, errors, warnings
    ));
    if total_files > files.len() {
        output.push_str(&format!(
            "Showing first {} file(s). Use path_prefix to narrow scope.\n",
            files.len()
        ));
    }
    for file in files {
        let versions = format_lsp_versions(&file.lsp_versions);
        output.push_str(&format!(
            "{} ({}, LSP analysis {}):\n",
            file.path,
            file.diagnostics.len(),
            versions
        ));
        for d in file.diagnostics.iter().take(5) {
            let severity = d.severity.as_deref().unwrap_or("unknown");
            output.push_str(&format!(
                "  Line {}: [{}] {} (col {}-{})\n",
                d.line + 1,
                severity,
                d.message,
                d.start_character,
                d.end_character,
            ));
        }
        if file.diagnostics.len() > 5 {
            output.push_str(&format!("  ... {} more\n", file.diagnostics.len() - 5));
        }
    }
    ToolResult::Success(output)
}

fn format_diagnostics_for_file(
    file_label: &str,
    diagnostics: &[DiagnosticFact],
    buffer_revision: Option<usize>,
    lsp_versions: &[i32],
) -> ToolResult {
    let revision = buffer_revision
        .map(|revision| revision.to_string())
        .unwrap_or_else(|| "not open".to_string());
    if diagnostics.is_empty() {
        return ToolResult::Success(format!(
            "Diagnostics for {file_label}\nCurrent buffer revision: {revision}\nLSP analysis: {}\nNo diagnostics.",
            format_lsp_versions(lsp_versions)
        ));
    }
    let mut output = String::new();
    output.push_str(&format!(
        "Diagnostics for {} ({} total)\nCurrent buffer revision: {}\nLSP analysis: {}\n",
        file_label,
        diagnostics.len(),
        revision,
        format_lsp_versions(lsp_versions),
    ));
    for d in diagnostics {
        let severity = d.severity.as_deref().unwrap_or("unknown");
        output.push_str(&format!(
            "  Line {}: [{}] {} (col {}-{})\n",
            d.line + 1,
            severity,
            d.message,
            d.start_character,
            d.end_character,
        ));
    }
    ToolResult::Success(output)
}

fn find_project_diagnostics_file<'a>(
    requested_path: &str,
    files: &'a [ProjectDiagnosticFile],
) -> Option<&'a ProjectDiagnosticFile> {
    let normalized = requested_path
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    files.iter().find(|entry| {
        let candidate = entry.path.replace('\\', "/");
        let candidate = candidate.trim_start_matches("./");
        candidate == normalized
            || candidate.ends_with(&format!("/{}", normalized))
            || normalized.ends_with(&format!("/{candidate}"))
    })
}
