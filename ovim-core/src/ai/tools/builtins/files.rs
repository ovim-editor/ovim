//! Built-in file, buffer, selection, search, and directory-listing read tools.

use super::{
    ensure_non_sensitive_or_approved, resolve_project_relative_path, resolve_project_root,
    ToolExecutionContext,
};
use crate::ai::scope::RequiredScope;
use crate::ai::tools::{ParamType, SideEffect, ToolDefinition, ToolParam, ToolResult};
use crate::ai::types::FileScope;
use crate::editor::grep;
use crate::unicode::byte_offset_for_grapheme;

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

pub(super) fn read_file_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_file".to_string(),
        description: "Read the currently open buffer. Use this for the file you're already viewing. \
            For other project files, use read_file_at_path instead. Returns empty if no file is open."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::File,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "start_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "First line to read (1-indexed, inclusive).".to_string(),
            },
            ToolParam {
                name: "end_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "Last line to read (1-indexed, inclusive).".to_string(),
            },
        ],
    }
}

pub(super) fn read_buffer_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_buffer".to_string(),
        description: "Read an open unnamed buffer by its stable buffer ID from workspace_context. Reading a buffer that is neither visible nor the chat target requires explicit user approval because Ovim cannot apply path-based sensitive-file rules."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::File,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![
            ToolParam {
                name: "buffer_id".to_string(),
                param_type: ParamType::Integer,
                required: true,
                description: "Stable buffer ID returned by workspace_context.".to_string(),
            },
            ToolParam {
                name: "start_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "First line to read (1-indexed, inclusive).".to_string(),
            },
            ToolParam {
                name: "end_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "Last line to read (1-indexed, inclusive).".to_string(),
            },
        ],
    }
}

pub(super) fn handle_read_file(args: &serde_json::Value, ctx: &ToolExecutionContext) -> ToolResult {
    if let Some(path) = ctx.visible_current_file.as_ref() {
        if let Err(e) = ensure_non_sensitive_or_approved(path, ctx) {
            return e;
        }
    }

    let lines: Vec<&str> = ctx.visible_buffer_content.lines().collect();
    let total = lines.len();

    if total == 0 {
        return ToolResult::Success(
            "[empty buffer] The current buffer has no content. \
             Use list_files to explore the project structure, \
             or read_file_at_path to read a specific file."
                .to_string(),
        );
    }

    let start = args
        .get("start_line")
        .and_then(|v| v.as_u64())
        .map(|n| n.saturating_sub(1) as usize)
        .unwrap_or(0);
    let end = args
        .get("end_line")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(total);

    let start = start.min(total);
    let end = end.min(total);
    if start >= end {
        return ToolResult::Success("[empty range]".to_string());
    }

    let mut output = String::new();
    let file_label = ctx.visible_file_path.as_deref().unwrap_or("[No Name]");
    output.push_str(&format!(
        "File: {} (lines {}-{} of {})\nBuffer revision: {}\n",
        file_label,
        start + 1,
        end,
        total,
        ctx.visible_buffer_revision,
    ));
    for (i, line) in lines[start..end].iter().enumerate() {
        output.push_str(&format!("{:>4} | {}\n", start + i + 1, line));
    }
    ToolResult::Success(output)
}

// ---------------------------------------------------------------------------
// read_file_at_path
// ---------------------------------------------------------------------------

pub(super) fn read_file_at_path_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_file_at_path".to_string(),
        description: "Read a file by path. Use when you need to examine files found via \
            list_files or search_project. Paths may be project-relative or absolute; access \
            outside the project requires user approval, except installed skill packages and \
            Cargo registry dependency sources. Returns file contents with line numbers."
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
                name: "path".to_string(),
                param_type: ParamType::String,
                required: true,
                description: "Project-relative or absolute file path. Outside-project access requires user approval except for installed skills and Cargo registry sources."
                    .to_string(),
            },
            ToolParam {
                name: "start_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "First line to read (1-indexed, inclusive).".to_string(),
            },
            ToolParam {
                name: "end_line".to_string(),
                param_type: ParamType::LineNumber,
                required: false,
                description: "Last line to read (1-indexed, inclusive).".to_string(),
            },
        ],
    }
}

pub(super) fn handle_read_file_at_path(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    let rel_path = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => p,
        _ => {
            return ToolResult::Error(
                "'path' parameter is required and must be non-empty".to_string(),
            )
        }
    };

    let (normalized, _root_normalized) = match resolve_project_relative_path(rel_path, ctx) {
        Ok(v) => v,
        Err(e) => return e,
    };

    // Check if file is already open in a buffer — use in-memory content
    // to stay consistent with edit_range / insert_lines / delete_lines.
    let normalized_canonical = normalized
        .canonicalize()
        .unwrap_or_else(|_| normalized.clone());
    let (content, buffer_revision) = if let Some(buf_content) = ctx.open_buffers.get(&normalized) {
        (
            buf_content.clone(),
            ctx.open_buffer_revisions.get(&normalized).copied(),
        )
    } else if let Some(buf_content) = ctx.open_buffers.get(&normalized_canonical) {
        (
            buf_content.clone(),
            ctx.open_buffer_revisions
                .get(&normalized_canonical)
                .copied(),
        )
    } else if normalized.is_file() {
        match std::fs::read_to_string(&normalized) {
            Ok(c) => (c, None),
            Err(e) => return ToolResult::Error(format!("failed to read '{}': {}", rel_path, e)),
        }
    } else {
        return ToolResult::Error(format!(
            "'{}' is not a file. Use list_files to see available files.",
            rel_path
        ));
    };

    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();

    if total == 0 {
        return ToolResult::Success(format!("File: {} (empty)\n", rel_path));
    }

    let start = args
        .get("start_line")
        .and_then(|v| v.as_u64())
        .map(|n| n.saturating_sub(1) as usize)
        .unwrap_or(0);
    let end = args
        .get("end_line")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(total);

    let start = start.min(total);
    let end = end.min(total);
    if start >= end {
        return ToolResult::Success("[empty range]".to_string());
    }

    let mut output = String::new();
    output.push_str(&format!(
        "File: {} (lines {}-{} of {})\n{}",
        rel_path,
        start + 1,
        end,
        total,
        buffer_revision
            .map(|revision| format!("Buffer revision: {revision}\n"))
            .unwrap_or_else(|| "Buffer revision: not open (disk content)\n".to_string()),
    ));
    for (i, line) in lines[start..end].iter().enumerate() {
        output.push_str(&format!("{:>4} | {}\n", start + i + 1, line));
    }
    ToolResult::Success(output)
}

// read_selection
// ---------------------------------------------------------------------------

pub(super) fn read_selection_def() -> ToolDefinition {
    ToolDefinition {
        name: "read_selection".to_string(),
        description: "Read the user's visual selection. Only works when the user has selected \
            text in the editor. If no selection exists, use read_file instead."
            .to_string(),
        required_scope: RequiredScope {
            file_scope: FileScope::File,
            shell: false,
            network: false,
        },
        side_effect: SideEffect::Read,
        custom_input_schema: None,
        parameters: vec![],
    }
}

pub(super) fn handle_read_selection(
    _args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    let Some((start_line, start_col, end_line, end_col)) = ctx.selection else {
        return ToolResult::Error(
            "No active selection. Use read_file to access the full buffer content, \
             or read_file_at_path to read other files."
                .to_string(),
        );
    };

    let lines: Vec<&str> = ctx.visible_buffer_content.lines().collect();
    if lines.is_empty() || start_line >= lines.len() {
        return ToolResult::Error("selection out of range".to_string());
    }

    let end_line = end_line.min(lines.len().saturating_sub(1));
    let mut output = String::new();
    output.push_str(&format!(
        "Selection: lines {}-{}\n",
        start_line + 1,
        end_line + 1
    ));

    for (i, line) in lines.iter().enumerate().take(end_line + 1).skip(start_line) {
        let grapheme_col_to_byte =
            |col: usize| byte_offset_for_grapheme(line, col).unwrap_or(line.len());
        let slice = if i == start_line && i == end_line {
            // Single line selection
            let mut sc = grapheme_col_to_byte(start_col);
            let mut ec = grapheme_col_to_byte(end_col);
            if sc > ec {
                std::mem::swap(&mut sc, &mut ec);
            }
            &line[sc..ec]
        } else if i == start_line {
            let sc = grapheme_col_to_byte(start_col);
            &line[sc..]
        } else if i == end_line {
            let ec = grapheme_col_to_byte(end_col);
            &line[..ec]
        } else {
            line
        };
        output.push_str(&format!("{:>4} | {}\n", i + 1, slice));
    }
    ToolResult::Success(output)
}

// ---------------------------------------------------------------------------
// search_project
// ---------------------------------------------------------------------------

pub(super) fn search_project_def() -> ToolDefinition {
    ToolDefinition {
        name: "search_project".to_string(),
        description: "Search for a regex pattern across all project files. Use to find where \
            functions, types, or patterns are defined or used. More efficient than reading files \
            one by one. Returns matching lines with file paths. Respects .gitignore."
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
                name: "query".to_string(),
                param_type: ParamType::String,
                required: true,
                description: "Search pattern (regex or literal string).".to_string(),
            },
            ToolParam {
                name: "max_results".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Maximum number of results (default 50, max 200).".to_string(),
            },
        ],
    }
}

pub(super) fn handle_search_project(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    let query = match args.get("query").and_then(|v| v.as_str()) {
        Some(q) if !q.is_empty() => q,
        _ => {
            return ToolResult::Error(
                "'query' parameter is required and must be non-empty".to_string(),
            )
        }
    };

    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(200))
        .unwrap_or(50);

    let project_root = match resolve_project_root(ctx) {
        Ok(root) => root,
        Err(e) => return e,
    };

    let matches = grep::grep_search_sync(query, &project_root, max_results.saturating_mul(2))
        .into_iter()
        .filter(|m| {
            let abs = project_root.join(&m.rel_path);
            ensure_non_sensitive_or_approved(&abs, ctx).is_ok()
        })
        .take(max_results)
        .collect::<Vec<_>>();

    if matches.is_empty() {
        return ToolResult::Success(format!("No matches found for '{query}'."));
    }

    let mut output = String::new();
    output.push_str(&format!(
        "Found {} match(es) for '{}':\n",
        matches.len(),
        query
    ));
    for m in &matches {
        output.push_str(&format!(
            "{}:{}:{}: {}\n",
            m.rel_path, m.line, m.col, m.content
        ));
    }
    ToolResult::Success(output)
}

// ---------------------------------------------------------------------------
// list_files
// ---------------------------------------------------------------------------

pub(super) fn list_files_def() -> ToolDefinition {
    ToolDefinition {
        name: "list_files".to_string(),
        description: "List files and directories in the project. Use FIRST when exploring an \
            unfamiliar project or when you don't know what files exist. Returns sorted file paths \
            relative to project root. Respects .gitignore."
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
                name: "path".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Subdirectory relative to project root (default: root).".to_string(),
            },
            ToolParam {
                name: "max_results".to_string(),
                param_type: ParamType::Integer,
                required: false,
                description: "Maximum number of files to list (default 200, max 1000).".to_string(),
            },
        ],
    }
}

pub(super) fn handle_list_files(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    let project_root = match resolve_project_root(ctx) {
        Ok(root) => root,
        Err(e) => return e,
    };

    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(1000))
        .unwrap_or(200);

    let search_dir = if let Some(subpath) = args.get("path").and_then(|v| v.as_str()) {
        let rel = subpath.trim();
        if rel.is_empty() {
            project_root.clone()
        } else {
            let (candidate, _root) = match resolve_project_relative_path(rel, ctx) {
                Ok(v) => v,
                Err(e) => return e,
            };
            candidate
        }
    } else {
        project_root.clone()
    };

    if !search_dir.is_dir() {
        return ToolResult::Error(format!("'{}' is not a directory", search_dir.display()));
    }

    let walker = grep::build_walker(&search_dir).build();

    let mut files = Vec::new();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.file_type().is_none_or(|ft| !ft.is_file()) {
            continue;
        }
        let rel_path = entry
            .path()
            .strip_prefix(&project_root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .to_string();
        if ensure_non_sensitive_or_approved(entry.path(), ctx).is_err() {
            continue;
        }
        files.push(rel_path);
    }

    if files.is_empty() {
        return ToolResult::Success("No files found.".to_string());
    }

    // Sort before capping so truncation keeps a deterministic (alphabetical)
    // subset instead of whatever order the directory walk produced.
    let total = files.len();
    files.sort();
    files.truncate(max_results);

    let mut output = String::new();
    if total > files.len() {
        output.push_str(&format!(
            "{} file(s), showing first {} alphabetically (use path or max_results to narrow):\n",
            total,
            files.len()
        ));
    } else {
        output.push_str(&format!("{} file(s):\n", files.len()));
    }
    for f in &files {
        output.push_str(f);
        output.push('\n');
    }
    ToolResult::Success(output)
}
