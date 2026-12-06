use super::strok::strok_vector_command;
use super::*;
use crate::ai::scope::{Capabilities, ScopeContext};
use crate::ai::tools::{ToolRegistry, ToolResult};
use crate::ai::types::{DiagnosticFact, FileScope};
use std::path::PathBuf;

fn test_ctx(content: &str) -> ToolExecutionContext {
    ToolExecutionContext {
        visible_buffer_content: content.to_string(),
        visible_file_path: Some("test.rs".to_string()),
        visible_buffer_revision: 7,
        visible_cursor: (0, 0),
        visible_diagnostics: vec![],
        visible_current_file: Some(PathBuf::from("test.rs")),
        buffer_content: content.to_string(),
        file_path: Some("test.rs".to_string()),
        buffer_revision: 7,
        cursor: (0, 0),
        selection: None,
        diagnostics: vec![],
        project_diagnostics: vec![],
        latest_test_run: None,
        scope_context: ScopeContext {
            current_file: Some(PathBuf::from("test.rs")),
            project_root: Some(PathBuf::from("/")),
        },
        capabilities: Capabilities {
            file_scope: FileScope::File,
            shell: false,
            network: false,
            allow_mutations: true,
        },
        approved_path_roots: Vec::new(),
        bypass_path_approvals: false,
        open_buffers: std::collections::HashMap::new(),
        open_buffer_revisions: std::collections::HashMap::new(),
        open_buffer_states: vec![OpenBufferState {
            buffer_id: 1,
            path: "test.rs".to_string(),
            unnamed: false,
            modified: false,
            revision: 7,
            visible: true,
            chat_target: true,
        }],
        lsp_enabled: false,
        lsp_languages: vec![],
        lsp_status: String::new(),
    }
}

#[test]
fn workspace_context_reports_editor_state_and_project_type() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::create_dir_all(dir.path().join("apps/web")).unwrap();
    std::fs::write(dir.path().join("apps/web/package.json"), "{}").unwrap();
    let mut ctx = test_ctx_with_project("", dir.path().to_path_buf());
    ctx.open_buffer_states[0].modified = true;
    ctx.lsp_enabled = true;
    ctx.lsp_languages = vec!["rust".to_string()];
    let result = execute_builtin(
        "workspace_context",
        &serde_json::json!({"include_git": false}),
        &ctx,
    );
    match result {
        ToolResult::Success(output) => {
            assert!(output.contains("Attached roots:"));
            assert!(output.contains("Visible buffer:"));
            assert!(output.contains("modified, revision 7"));
            assert!(output.contains("Editor: 1 unsaved buffer"));
            assert!(output.contains("Rust, Cargo"));
            assert!(output.contains("JavaScript/TypeScript, npm-compatible (apps/web)"));
            assert!(output.contains("LSP: active (rust)"));
            assert!(output.contains("Diagnostics:"));
        }
        ToolResult::Error(error) => panic!("expected success, got error: {error}"),
    }
}

#[test]
fn workspace_context_sections_can_be_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx_with_project("", dir.path().to_path_buf());
    let result = execute_builtin(
        "workspace_context",
        &serde_json::json!({
            "include_git": false,
            "include_projects": false,
            "include_diagnostics_summary": false
        }),
        &ctx,
    );
    match result {
        ToolResult::Success(output) => {
            assert!(!output.contains("Branch:"));
            assert!(!output.contains("Detected projects:"));
            assert!(!output.contains("Diagnostics:"));
        }
        ToolResult::Error(error) => panic!("expected success, got error: {error}"),
    }
}

#[test]
fn workspace_context_reports_editor_metadata_without_a_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx_with_project("notes\n", dir.path().to_path_buf());
    ctx.scope_context.project_root = None;

    let result = execute_builtin(
        "workspace_context",
        &serde_json::json!({"include_git": false, "include_projects": false}),
        &ctx,
    );
    match result {
        ToolResult::Success(output) => {
            assert!(output.contains("Workspace: unavailable"), "{output}");
            assert!(output.contains("buffer 1"), "{output}");
        }
        ToolResult::Error(error) => panic!("expected metadata without root, got: {error}"),
    }

    let definition = workspace_context_def();
    assert_eq!(definition.required_scope.file_scope, FileScope::File);
}

#[test]
fn workspace_context_selection_end_column_is_inclusive() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx_with_project("alpha beta\n", dir.path().to_path_buf());
    // "alpha" selected: grapheme columns 0..5 (end exclusive). The report
    // must print the inclusive one-based end column (5), which is what
    // select_text consumes, not one past the last selected column (6).
    ctx.selection = Some((0, 0, 0, 5));
    let result = execute_builtin(
        "workspace_context",
        &serde_json::json!({"include_git": false, "include_projects": false}),
        &ctx,
    );
    match result {
        ToolResult::Success(output) => {
            assert!(
                output.contains("Selection: 1:1-1:5\n"),
                "unexpected selection line in: {output}"
            );
        }
        ToolResult::Error(error) => panic!("expected success, got error: {error}"),
    }
}

#[test]
fn workspace_context_empty_selection_never_reads_backwards() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx_with_project("alpha beta\n", dir.path().to_path_buf());
    // Degenerate empty selection (start == end, both exclusive-end 4).
    ctx.selection = Some((0, 4, 0, 4));
    let result = execute_builtin(
        "workspace_context",
        &serde_json::json!({"include_git": false, "include_projects": false}),
        &ctx,
    );
    match result {
        ToolResult::Success(output) => {
            assert!(
                output.contains("Selection: 1:5-1:5\n"),
                "unexpected selection line in: {output}"
            );
        }
        ToolResult::Error(error) => panic!("expected success, got error: {error}"),
    }
}

#[test]
fn mutation_schemas_require_expected_revision() {
    let registry = ToolRegistry::new();
    for name in [
        "edit_range",
        "insert_lines",
        "delete_lines",
        "write_file_at_path",
        "create_file",
        "apply_patch_at_path",
        "restore_file",
    ] {
        let tool = registry.get(name).expect("registered mutation tool");
        let revision = tool
            .parameters
            .iter()
            .find(|parameter| parameter.name == "expected_revision")
            .expect("expected_revision parameter");
        assert!(revision.required, "{name} must require expected_revision");
    }
}

#[test]
fn read_file_full() {
    let ctx = test_ctx("line 1\nline 2\nline 3");
    let result = execute_builtin("read_file", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("line 1"));
            assert!(s.contains("line 3"));
            assert!(s.contains("lines 1-3 of 3"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_file_range() {
    let ctx = test_ctx("a\nb\nc\nd\ne");
    let result = execute_builtin(
        "read_file",
        &serde_json::json!({"start_line": 2, "end_line": 4}),
        &ctx,
    );
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("lines 2-4 of 5"));
            assert!(!s.contains("| a"));
            assert!(s.contains("| b"));
            assert!(s.contains("| d"));
            assert!(!s.contains("| e"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_file_empty() {
    let ctx = test_ctx("");
    let result = execute_builtin("read_file", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => assert!(s.contains("[empty buffer]")),
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_selection_no_selection() {
    let ctx = test_ctx("hello world");
    let result = execute_builtin("read_selection", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Error(s) => assert!(s.contains("No active selection")),
        ToolResult::Success(_) => panic!("expected error"),
    }
}

#[test]
fn read_selection_single_line() {
    let mut ctx = test_ctx("hello world\nsecond line");
    ctx.selection = Some((0, 6, 0, 11));
    let result = execute_builtin("read_selection", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("world"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_selection_unicode_grapheme_boundaries() {
    // Selection columns are grapheme-based; slicing must stay UTF-8 boundary-safe.
    let mut ctx = test_ctx("a🙂b\nsecond line");
    ctx.selection = Some((0, 1, 0, 2));
    let result = execute_builtin("read_selection", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("🙂"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_diagnostics_empty() {
    let ctx = test_ctx("fn main() {}");
    let result = execute_builtin("read_diagnostics", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => assert!(s.contains("No diagnostics")),
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_diagnostics_with_items() {
    let mut ctx = test_ctx("fn main() {}");
    ctx.visible_diagnostics = vec![DiagnosticFact {
        message: "unused variable".to_string(),
        severity: Some("warning".to_string()),
        line: 0,
        start_character: 4,
        end_character: 8,
    }];
    let result = execute_builtin("read_diagnostics", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("unused variable"));
            assert!(s.contains("[warning]"));
            assert!(s.contains("1 total"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_diagnostics_for_specific_path() {
    let mut ctx = test_ctx("fn main() {}");
    ctx.project_diagnostics = vec![ProjectDiagnosticFile {
        path: "src/main.rs".to_string(),
        diagnostics: vec![DiagnosticFact {
            message: "type mismatch".to_string(),
            severity: Some("error".to_string()),
            line: 4,
            start_character: 8,
            end_character: 13,
        }],
        buffer_revision: Some(11),
        lsp_versions: vec![7],
    }];
    let result = execute_builtin(
        "read_diagnostics",
        &serde_json::json!({"path": "src/main.rs"}),
        &ctx,
    );
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("type mismatch"));
            assert!(s.contains("[error]"));
            assert!(s.contains("Current buffer revision: 11"));
            assert!(s.contains("LSP analysis: document version 7"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_project_diagnostics_summary() {
    let mut ctx = test_ctx_with_project("", PathBuf::from("/repo"));
    ctx.project_diagnostics = vec![
        ProjectDiagnosticFile {
            path: "src/main.rs".to_string(),
            diagnostics: vec![DiagnosticFact {
                message: "type mismatch".to_string(),
                severity: Some("error".to_string()),
                line: 10,
                start_character: 2,
                end_character: 7,
            }],
            buffer_revision: Some(3),
            lsp_versions: vec![4],
        },
        ProjectDiagnosticFile {
            path: "src/lib.rs".to_string(),
            diagnostics: vec![DiagnosticFact {
                message: "unused variable".to_string(),
                severity: Some("warning".to_string()),
                line: 3,
                start_character: 1,
                end_character: 6,
            }],
            buffer_revision: None,
            lsp_versions: vec![],
        },
    ];

    let result = execute_builtin("read_project_diagnostics", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("Project diagnostics"));
            assert!(s.contains("src/main.rs"));
            assert!(s.contains("src/lib.rs"));
            assert!(s.contains("LSP analysis document version 4"));
            assert!(s.contains("exact analyzed revision unavailable"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn unknown_tool_returns_error() {
    let ctx = test_ctx("hello");
    let result = execute_builtin("nonexistent", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Error(s) => assert!(s.contains("unknown built-in tool")),
        ToolResult::Success(_) => panic!("expected error"),
    }
}

#[test]
fn mutation_tool_returns_error_via_execute_builtin() {
    let ctx = test_ctx("hello");
    let result = execute_builtin("edit_range", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Error(s) => assert!(s.contains("mutation tool")),
        ToolResult::Success(_) => panic!("expected error"),
    }
}

fn test_ctx_with_project(content: &str, project_root: PathBuf) -> ToolExecutionContext {
    ToolExecutionContext {
        visible_buffer_content: content.to_string(),
        visible_file_path: Some("test.rs".to_string()),
        visible_buffer_revision: 7,
        visible_cursor: (0, 0),
        visible_diagnostics: vec![],
        visible_current_file: Some(PathBuf::from("test.rs")),
        buffer_content: content.to_string(),
        file_path: Some("test.rs".to_string()),
        buffer_revision: 7,
        cursor: (0, 0),
        selection: None,
        diagnostics: vec![],
        project_diagnostics: vec![],
        latest_test_run: None,
        scope_context: ScopeContext {
            current_file: Some(PathBuf::from("test.rs")),
            project_root: Some(project_root),
        },
        capabilities: Capabilities {
            file_scope: FileScope::Project,
            shell: false,
            network: false,
            allow_mutations: true,
        },
        approved_path_roots: Vec::new(),
        bypass_path_approvals: false,
        open_buffers: std::collections::HashMap::new(),
        open_buffer_revisions: std::collections::HashMap::new(),
        open_buffer_states: vec![OpenBufferState {
            buffer_id: 1,
            path: "test.rs".to_string(),
            unnamed: false,
            modified: false,
            revision: 7,
            visible: true,
            chat_target: true,
        }],
        lsp_enabled: false,
        lsp_languages: vec![],
        lsp_status: String::new(),
    }
}

#[test]
fn search_project_finds_matches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "hello world\nfoo bar\n").unwrap();
    std::fs::write(root.join("b.txt"), "hello again\n").unwrap();

    let ctx = test_ctx_with_project("", root.to_path_buf());
    let result = execute_builtin(
        "search_project",
        &serde_json::json!({"query": "hello"}),
        &ctx,
    );
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("2 match(es)"));
            assert!(s.contains("a.txt"));
            assert!(s.contains("b.txt"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn search_project_respects_max_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Create a file with many matching lines
    let content: String = (0..50).map(|i| format!("needle {i}\n")).collect();
    std::fs::write(root.join("many.txt"), &content).unwrap();

    let ctx = test_ctx_with_project("", root.to_path_buf());
    let result = execute_builtin(
        "search_project",
        &serde_json::json!({"query": "needle", "max_results": 5}),
        &ctx,
    );
    match result {
        ToolResult::Success(s) => {
            // Header line also contains "match(es)" so count lines with file path format
            let match_count = s.lines().filter(|l| l.starts_with("many.txt:")).count();
            assert_eq!(match_count, 5, "got {match_count} matches, expected 5");
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn search_project_empty_query_error() {
    let result = execute_builtin(
        "search_project",
        &serde_json::json!({"query": ""}),
        &test_ctx_with_project("", PathBuf::from("/")),
    );
    match result {
        ToolResult::Error(s) => assert!(s.contains("required")),
        ToolResult::Success(_) => panic!("expected error"),
    }
    // Also test missing query
    let result = execute_builtin(
        "search_project",
        &serde_json::json!({}),
        &test_ctx_with_project("", PathBuf::from("/")),
    );
    match result {
        ToolResult::Error(s) => assert!(s.contains("required")),
        ToolResult::Success(_) => panic!("expected error"),
    }
}

#[test]
fn list_files_returns_project_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();

    let ctx = test_ctx_with_project("", root.to_path_buf());
    let result = execute_builtin("list_files", &serde_json::json!({}), &ctx);
    match result {
        ToolResult::Success(s) => {
            assert!(s.contains("3 file(s)"));
            assert!(s.contains("Cargo.toml"));
            assert!(s.contains("src/main.rs"));
            assert!(s.contains("src/lib.rs"));
        }
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn list_files_path_traversal_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx_with_project("", dir.path().to_path_buf());
    let result = execute_builtin("list_files", &serde_json::json!({"path": "../etc"}), &ctx);
    match result {
        ToolResult::Error(s) => assert!(s.contains("traversal")),
        ToolResult::Success(_) => panic!("expected error for path traversal"),
    }
}

#[test]
fn read_file_at_path_blocks_sensitive_env_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join(".env"), "API_KEY=secret\n").unwrap();
    let ctx = test_ctx_with_project("", root.to_path_buf());
    let result = execute_builtin(
        "read_file_at_path",
        &serde_json::json!({"path": ".env"}),
        &ctx,
    );
    match result {
        ToolResult::Error(s) => assert!(s.contains("Access blocked")),
        ToolResult::Success(_) => panic!("expected sensitive path block"),
    }
}

#[test]
fn read_file_at_path_allows_sensitive_when_approved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let env_path = root.join(".env");
    std::fs::write(&env_path, "API_KEY=secret\n").unwrap();
    let mut ctx = test_ctx_with_project("", root.to_path_buf());
    ctx.approved_path_roots = vec![env_path.clone()];
    let result = execute_builtin(
        "read_file_at_path",
        &serde_json::json!({"path": ".env"}),
        &ctx,
    );
    match result {
        ToolResult::Success(s) => assert!(s.contains("API_KEY=secret")),
        ToolResult::Error(e) => panic!("expected success, got error: {e}"),
    }
}

#[test]
fn read_file_at_path_allows_sensitive_in_yolo_mode() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join(".env"), "API_KEY=secret\n").unwrap();
    let mut ctx = test_ctx_with_project("", root.to_path_buf());
    ctx.bypass_path_approvals = true;

    let result = execute_builtin(
        "read_file_at_path",
        &serde_json::json!({"path": ".env"}),
        &ctx,
    );

    match result {
        ToolResult::Success(s) => assert!(s.contains("API_KEY=secret")),
        ToolResult::Error(e) => panic!("expected YOLO mode to bypass approval, got: {e}"),
    }
}

#[test]
fn strok_vector_builds_only_read_only_project_scoped_commands() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mark.strok"), "documentsize 24x24\n").unwrap();
    let ctx = test_ctx_with_project("", dir.path().to_path_buf());

    let intro = strok_vector_command(&serde_json::json!({"operation": "intro"}), &ctx).unwrap();
    assert_eq!(intro.arguments, ["agent-intro"]);

    let mut ctx = ctx;
    let canonical = dir.path().join("mark.strok").canonicalize().unwrap();
    ctx.open_buffers.insert(
        canonical,
        "documentsize 48x48\n# unsaved source\n".to_string(),
    );
    let inspect = strok_vector_command(
        &serde_json::json!({
            "operation": "inspect",
            "path": "mark.strok",
            "selector": "outline"
        }),
        &ctx,
    )
    .unwrap();
    assert_eq!(
        inspect.arguments,
        ["inspect", "outline", "--detail", "structural", "--json"]
    );
    assert_eq!(
        inspect.in_memory_source.as_deref(),
        Some("documentsize 48x48\n# unsaved source\n")
    );
    let expected_path = dir.path().join("mark.strok");
    assert_eq!(inspect.file.as_deref(), Some(expected_path.as_path()));

    let unsaved_path = dir.path().join("new.strok");
    ctx.open_buffers.insert(
        unsaved_path.clone(),
        "documentsize 32x32\n# not on disk yet\n".to_string(),
    );
    let audit = strok_vector_command(
        &serde_json::json!({"operation": "audit", "path": "new.strok"}),
        &ctx,
    )
    .unwrap();
    assert_eq!(audit.file.as_deref(), Some(unsaved_path.as_path()));
    assert_eq!(
        audit.in_memory_source.as_deref(),
        Some("documentsize 32x32\n# not on disk yet\n")
    );

    let uppercase_path = dir.path().join("badge.STROK");
    ctx.open_buffers
        .insert(uppercase_path.clone(), "documentsize 16x16\n".to_string());
    let uppercase = strok_vector_command(
        &serde_json::json!({"operation": "inspect", "path": "badge.STROK"}),
        &ctx,
    )
    .unwrap();
    assert_eq!(uppercase.file.as_deref(), Some(uppercase_path.as_path()));

    let oversized_selector = "x".repeat(4 * 1024 + 1);
    let error = strok_vector_command(
        &serde_json::json!({
            "operation": "inspect",
            "path": "mark.strok",
            "selector": oversized_selector,
        }),
        &ctx,
    )
    .unwrap_err();
    assert!(matches!(error, ToolResult::Error(message) if message.contains("selector")));

    let error = strok_vector_command(
        &serde_json::json!({"operation": "audit", "path": "../mark.strok"}),
        &ctx,
    )
    .unwrap_err();
    assert!(matches!(error, ToolResult::Error(message) if message.contains("traversal")));
}
