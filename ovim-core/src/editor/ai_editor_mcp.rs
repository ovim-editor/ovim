//! Narrow MCP facade over canonical editor operations. Requests reach the editor
//! only through the owning provider job, never through global session discovery.
use super::{
    ai_chat_state::{CodeExplanationContinuation, PendingWalkthroughCall},
    ai_external_agent::{ExternalPermission, PermissionReply},
    Editor,
};
use crate::ai::{
    tools::{schema, EditorBridgeTool},
    ToolCallInfo, ToolResult,
};
use crate::mcp::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};
use serde_json::{json, Value};
use std::path::PathBuf;
use tokio::sync::oneshot;

fn reply(id: Value, result: Result<Value, JsonRpcError>) -> Value {
    let (result, error) = match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(error)),
    };
    serde_json::to_value(JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id: Some(id),
        result,
        error,
    })
    .expect("RPC serializes")
}

pub(super) fn tool_reply(id: Value, result: ToolResult) -> Value {
    let (text, failed) = match result {
        ToolResult::Success(text) => (text, false),
        ToolResult::Error(text) => (text, true),
    };
    // Whatever the editor tools return goes to Claude's provider, so it gets
    // the same token redaction as other remote providers receive.
    let text = crate::ai::redact_tool_text(&text);
    reply(
        id,
        Ok(json!({"content":[{"type":"text", "text":text}], "isError":failed})),
    )
}

pub(super) fn walkthrough_reply(id: Value, request_id: &str, result: ToolResult) -> Value {
    match result {
        ToolResult::Success(outcome) => tool_reply(
            id,
            ToolResult::Success(
                json!({"outcome":outcome, "ovim_walkthrough_id":request_id}).to_string(),
            ),
        ),
        error => tool_reply(id, error),
    }
}

enum OpenTarget {
    Inside(PathBuf),
    Outside { path: PathBuf, root: PathBuf },
}

/// An editor-bridge `open_file` for a file outside the turn's workspace,
/// waiting on the user's approval.
pub(crate) struct OutsideOpenRequest {
    request_id: String,
    rpc_id: Value,
    response: oneshot::Sender<Value>,
    pub path: PathBuf,
    root: PathBuf,
    args: Value,
}

impl OutsideOpenRequest {
    fn reply(self, result: ToolResult) {
        let _ = self.response.send(tool_reply(self.rpc_id, result));
    }

    pub(super) fn summary(&self) -> String {
        format!(
            "Claude Code: open_file\n\nOpen a file outside the workspace:\n{}\n\nWorkspace: {}\n\nThe file opens in the editor, where Claude can read it through the editor tools.\n\nApproval applies to this invocation only.",
            self.path.display(),
            self.root.display()
        )
    }
}

fn bridge_schema(tool: &crate::ai::ToolDefinition, operation: EditorBridgeTool) -> Value {
    let mut input = schema::input_schema(tool);
    if operation == EditorBridgeTool::OpenFile {
        // Navigation is available in read-only queries; creation is not.
        input["properties"]["create"] = json!({"type":"boolean", "const":false, "description":"This editor connection opens existing files only."});
        input["properties"]["column"]["minimum"] = json!(1);
    }
    input
}

impl Editor {
    pub(crate) fn handle_editor_mcp_request(
        &mut self,
        request_id: String,
        value: Value,
        response: oneshot::Sender<Value>,
    ) {
        if response.is_closed() {
            return;
        }
        let rpc_id = value.get("id").cloned().unwrap_or(Value::Null);
        let parsed = serde_json::from_value::<JsonRpcRequest>(value);
        let request = match parsed {
            Ok(request)
                if request.jsonrpc == "2.0"
                    && request
                        .id
                        .as_ref()
                        .is_some_and(|id| id.is_string() || id.is_number()) =>
            {
                request
            }
            _ => {
                let _ = response.send(reply(rpc_id, Err(JsonRpcError::invalid_request())));
                return;
            }
        };
        if self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.external_agent.as_ref())
            .is_none()
        {
            let _ = response.send(reply(
                rpc_id,
                Err(JsonRpcError::internal_error(
                    "Editor connection is no longer active",
                )),
            ));
            return;
        }
        let result = match request.method.as_str() {
            "initialize" => {
                match serde_json::from_value::<crate::mcp::InitializeParams>(request.params) {
                    Ok(_) => Ok(
                        json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"ovim-editor", "version":env!("CARGO_PKG_VERSION")}}),
                    ),
                    Err(error) => Err(JsonRpcError::invalid_params(&error.to_string())),
                }
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                let mut tools = self.ai_state.tool_registry.editor_bridge_tools().map(|(tool, operation)| {
                    json!({"name":tool.name, "description":tool.description, "inputSchema":bridge_schema(tool, operation),
                        "annotations":{"readOnlyHint":matches!(operation, EditorBridgeTool::Context | EditorBridgeTool::ReadDiff | EditorBridgeTool::DebugState | EditorBridgeTool::DebugEval), "destructiveHint":false, "openWorldHint":false}})
                }).collect::<Vec<_>>();
                tools.sort_by_key(|tool| tool["name"].as_str().unwrap_or_default().to_owned());
                Ok(json!({"tools":tools}))
            }
            "tools/call" => {
                self.call_editor_mcp_tool(request_id, rpc_id, request.params, response);
                return;
            }
            _ => Err(JsonRpcError::method_not_found(&request.method)),
        };
        let _ = response.send(reply(rpc_id, result));
    }

    fn call_editor_mcp_tool(
        &mut self,
        request_id: String,
        rpc_id: Value,
        params: Value,
        response: oneshot::Sender<Value>,
    ) {
        let name = params["name"].as_str().unwrap_or_default();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        let tool = self
            .ai_state
            .tool_registry
            .editor_bridge_tools()
            .find(|(tool, _)| tool.name == name)
            .map(|(tool, op)| (bridge_schema(tool, op), op));
        let Some((input_schema, operation)) = tool else {
            let _ = response.send(tool_reply(
                rpc_id,
                ToolResult::Error("Tool is not available on this editor connection".into()),
            ));
            return;
        };
        if let Err(error) = jsonschema::validate(&input_schema, &args) {
            let _ = response.send(tool_reply(
                rpc_id,
                ToolResult::Error(format!("Invalid tool input: {error}")),
            ));
            return;
        }
        // A walkthrough owns navigation until the user finishes or dismisses it.
        if !matches!(
            operation,
            EditorBridgeTool::Context | EditorBridgeTool::ReadDiff | EditorBridgeTool::DebugState
        ) && self.ai_chat_has_pending_code_explanation()
        {
            let _ = response.send(tool_reply(
                rpc_id,
                ToolResult::Error(
                    "Finish or dismiss the current walkthrough before navigating".into(),
                ),
            ));
            return;
        }
        let result = match operation {
            EditorBridgeTool::Context => {
                let mut context = self.build_tool_execution_context();
                context.scope_context.project_root = self
                    .ai_state
                    .chat
                    .as_ref()
                    .and_then(|chat| chat.external_agent.as_ref())
                    .map(|state| state.root.clone());
                // The external provider's read boundary is its turn workspace,
                // as for editor_mcp_path, rather than the native chat profile.
                context.capabilities.file_scope = crate::ai::FileScope::Project;
                match crate::ai::tools::builtins::execute_builtin(name, &args, &context) {
                    ToolResult::Success(orientation) => ToolResult::Success(format!(
                        "{orientation}\n\n{}",
                        self.build_editor_state_context(4_000)
                    )),
                    error => error,
                }
            }
            EditorBridgeTool::OpenFile => {
                match self.editor_mcp_open_target(args["path"].as_str().unwrap_or_default()) {
                    Ok(OpenTarget::Inside(path)) => {
                        self.handle_open_file_at_absolute_path(&path, &args, false)
                    }
                    Ok(OpenTarget::Outside { path, root }) => {
                        self.ask_outside_open(OutsideOpenRequest {
                            request_id,
                            rpc_id,
                            response,
                            path,
                            root,
                            args,
                        });
                        return;
                    }
                    Err(error) => ToolResult::Error(error),
                }
            }
            EditorBridgeTool::Explain => {
                let mut args = args;
                // Resolve against the turn's original workspace, not a later UI selection.
                for step in args["steps"].as_array_mut().expect("validated steps") {
                    if let Some(path) = step.get("path").and_then(Value::as_str) {
                        match self.editor_mcp_path(path) {
                            Ok(path) => step["path"] = json!(path),
                            Err(error) => {
                                let _ = response.send(tool_reply(rpc_id, ToolResult::Error(error)));
                                return;
                            }
                        }
                    }
                }
                let call = ToolCallInfo {
                    id: request_id.clone(),
                    name: name.into(),
                    arguments: args,
                };
                let continuation = CodeExplanationContinuation::EditorMcp {
                    request_id,
                    rpc_id,
                    response,
                };
                if let Err((error, continuation)) =
                    self.begin_code_explanation(call, Some(continuation))
                {
                    if let Some(CodeExplanationContinuation::EditorMcp {
                        rpc_id, response, ..
                    }) = continuation.map(|continuation| *continuation)
                    {
                        let _ = response.send(tool_reply(rpc_id, error));
                    }
                }
                return;
            }
            EditorBridgeTool::ReadDiff => self.execute_read_diff_tool(&args),
            EditorBridgeTool::ShowCustomDiff => {
                let call = ToolCallInfo {
                    id: request_id.clone(),
                    name: name.into(),
                    arguments: args,
                };
                self.execute_show_custom_diff_tool(&call)
            }
            EditorBridgeTool::DebugState
            | EditorBridgeTool::DebugBreakpoint
            | EditorBridgeTool::DebugStart
            | EditorBridgeTool::DebugStop
            | EditorBridgeTool::DebugStep
            | EditorBridgeTool::DebugEval
            | EditorBridgeTool::DebugSetVariable
            | EditorBridgeTool::DebugReload
            | EditorBridgeTool::DebugWatchpoint
            | EditorBridgeTool::DebugTrace
            | EditorBridgeTool::VerifyChange => self.execute_debug_tool(name, &args),
        };
        let _ = response.send(tool_reply(rpc_id, result));
    }

    /// Resolve `open_file`'s path. Relative paths start at the turn's
    /// workspace; absolute and `~` paths are taken as given. A file outside
    /// the workspace (including through a symlink) needs the user's approval.
    fn editor_mcp_open_target(&self, path: &str) -> Result<OpenTarget, String> {
        let root = &self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.external_agent.as_ref())
            .ok_or("Editor connection ended")?
            .root;
        let expanded = crate::commands::expand_tilde(path)?;
        let path = root
            .join(expanded)
            .canonicalize()
            .map_err(|error| format!("Cannot open {path}: {error}"))?;
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        Ok(if path.starts_with(root) {
            OpenTarget::Inside(path)
        } else {
            OpenTarget::Outside {
                path,
                root: root.clone(),
            }
        })
    }

    /// Hold an outside-workspace `open_file` on the approval prompt. One
    /// decision is shown at a time, so a second request waits its turn by
    /// being refused while another prompt is open.
    fn ask_outside_open(&mut self, request: OutsideOpenRequest) {
        let Some(state) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.external_agent.as_mut())
        else {
            return request.reply(ToolResult::Error("Editor connection ended".into()));
        };
        if state.permission.is_some() {
            return request.reply(ToolResult::Error(
                "Another approval is waiting for the user; try again after it is answered".into(),
            ));
        }
        let permission = ExternalPermission::outside_open(request);
        let summary = permission.summary();
        state.permission = Some(permission);
        self.ai_state.ai_attention_generation =
            self.ai_state.ai_attention_generation.saturating_add(1);
        self.set_status_message(summary);
    }

    pub(super) fn resolve_outside_open(&mut self, request: OutsideOpenRequest, allow: bool) {
        if !allow {
            self.set_status_message(format!("Denied opening {}", request.path.display()));
            let path = request.path.display().to_string();
            return request.reply(ToolResult::Error(format!("The user denied opening {path}")));
        }
        let result = self.handle_open_file_at_absolute_path(&request.path, &request.args, false);
        if matches!(result, ToolResult::Success(_)) {
            self.set_status_message(format!("Opened {}", request.path.display()));
        }
        request.reply(result);
    }

    /// Answer a pending outside-workspace `open_file` when Claude's own
    /// permission prompt needs the slot.
    pub(super) fn supersede_outside_open(&mut self) {
        if let Some(request) = self.take_outside_open(|_| true) {
            request.reply(ToolResult::Error(
                "Claude Code asked for another permission before the user answered; ask again if the file is still needed".into(),
            ));
        }
    }

    fn take_outside_open(
        &mut self,
        matches: impl FnOnce(&OutsideOpenRequest) -> bool,
    ) -> Option<OutsideOpenRequest> {
        let state = self.ai_state.chat.as_mut()?.external_agent.as_mut()?;
        match &state.permission.as_ref()?.response {
            PermissionReply::OpenFile(request) if matches(request) => {}
            _ => return None,
        }
        match state.permission.take()?.response {
            PermissionReply::OpenFile(request) => Some(request),
            PermissionReply::Provider(_) => unreachable!("checked above"),
        }
    }

    fn editor_mcp_path(&self, path: &str) -> Result<std::path::PathBuf, String> {
        let state = self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.external_agent.as_ref())
            .ok_or("Editor connection ended")?;
        let path = state
            .root
            .join(path)
            .canonicalize()
            .map_err(|error| format!("Cannot open path: {error}"))?;
        if !path.starts_with(&state.root) || !path.is_file() {
            return Err(
                "Editor navigation is limited to existing files in this turn's workspace".into(),
            );
        }
        Ok(path)
    }

    /// Keep invocation-time snapshots available under the provider's tool ID
    /// for the existing replay UI. The marker comes from our own MCP result.
    pub(crate) fn bind_editor_walkthrough_result(&mut self, tool_id: &str, content: &str) {
        fn marker(value: &Value) -> Option<String> {
            if let Some(id) = value.get("ovim_walkthrough_id").and_then(Value::as_str) {
                return Some(id.into());
            }
            if let Some(blocks) = value.as_array() {
                return blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .filter_map(|text| serde_json::from_str::<Value>(text).ok())
                    .find_map(|value| marker(&value));
            }
            None
        }
        let Some(id) = serde_json::from_str::<Value>(content)
            .ok()
            .and_then(|value| marker(&value))
        else {
            return;
        };
        if let Some(chat) = self.ai_state.chat.as_mut() {
            if let Some(entry) = chat
                .code_explanation_cache
                .iter_mut()
                .find(|entry| entry.tool_call_id == id)
            {
                entry.tool_call_id = tool_id.into();
            }
        }
    }

    pub(crate) fn abort_editor_mcp_walkthrough(&mut self) {
        if self.editor_mcp_walkthrough_request().is_none() {
            return;
        }
        if let Some(CodeExplanationContinuation::EditorMcp {
            rpc_id, response, ..
        }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.take_parked_as::<PendingWalkthroughCall>())
            .map(|blocked| blocked.continuation)
        {
            let _ = response.send(tool_reply(
                rpc_id,
                ToolResult::Error("Provider turn ended before the walkthrough completed".into()),
            ));
        }
        self.finish_code_explanation(true);
        self.set_status_message("Provider turn ended; walkthrough closed");
    }

    pub(crate) fn cancel_editor_mcp_request(&mut self, id: &str) {
        if self
            .take_outside_open(|request| request.request_id == id)
            .is_some()
        {
            self.set_status_message("Claude Code withdrew its request to open a file");
        }
        if self.editor_mcp_walkthrough_request() == Some(id) {
            self.finish_code_explanation(true);
        }
    }

    /// The editor-MCP request whose walkthrough call is parked, if any.
    fn editor_mcp_walkthrough_request(&self) -> Option<&str> {
        match &self
            .ai_state
            .chat
            .as_ref()?
            .parked_as::<PendingWalkthroughCall>()?
            .continuation
        {
            CodeExplanationContinuation::EditorMcp { request_id, .. } => Some(request_id),
            CodeExplanationContinuation::Tool(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ai_external_agent::tests::{attach, editor};
    use super::*;
    use crate::ai::StreamChunk;

    fn request(
        editor: &mut Editor,
        id: &str,
        method: &str,
        params: Value,
    ) -> oneshot::Receiver<Value> {
        let (tx, rx) = oneshot::channel();
        editor.handle_editor_mcp_request(
            id.into(),
            json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}),
            tx,
        );
        rx
    }

    #[tokio::test]
    async fn bridge_context_includes_test_panel_failures() {
        let mut editor = editor();
        let _tx = attach(&mut editor);
        let cwd = std::env::current_dir().unwrap();
        editor
            .build
            .test_panel
            .start_run("nearest", "test payment".into(), cwd);
        let run = editor.build.test_panel.runs.last_mut().unwrap();
        run.status = crate::editor::TestRunStatus::Failed;
        run.lines.push("Expected 200, received 409".into());
        let response = request(
            &mut editor,
            "tests",
            "tools/call",
            json!({"name":"workspace_context", "arguments":{"include_git":false}}),
        )
        .await
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Status: failed"), "{text}");
        assert!(text.contains("Expected 200, received 409"), "{text}");
        let other = tempfile::tempdir().unwrap();
        editor.build.test_panel.runs.last_mut().unwrap().cwd = other.path().to_path_buf();
        let response = request(
            &mut editor,
            "outside",
            "tools/call",
            json!({"name":"workspace_context", "arguments":{"include_git":false}}),
        )
        .await
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("outside approved scope"), "{text}");
        assert!(!text.contains("Expected 200, received 409"), "{text}");
    }

    #[tokio::test]
    async fn bridge_context_redacts_tokens_before_they_reach_claude() {
        let mut editor = editor();
        let _tx = attach(&mut editor);
        let cwd = std::env::current_dir().unwrap();
        editor
            .build
            .test_panel
            .start_run("nearest", "test login".into(), cwd);
        let run = editor.build.test_panel.runs.last_mut().unwrap();
        run.status = crate::editor::TestRunStatus::Failed;
        run.lines
            .push("request failed, Authorization: Bearer abcdef0123456789xyz".into());
        editor.buffer_mut().replace_all("let key = \"visible\";\n");
        editor.set_file_path("/tmp/redaction-fixture.rs".into());
        let response = request(
            &mut editor,
            "redact",
            "tools/call",
            json!({"name":"workspace_context", "arguments":{"include_git":false}}),
        )
        .await
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("request failed"), "{text}");
        assert!(!text.contains("abcdef0123456789xyz"), "{text}");
        assert!(text.contains("[REDACTED_TOKEN]"), "{text}");
    }

    #[tokio::test]
    async fn bridge_context_withholds_a_sensitive_active_file() {
        let directory = tempfile::tempdir().unwrap();
        let mut editor = editor();
        let _tx = attach(&mut editor);
        editor
            .buffer_mut()
            .replace_all("STRIPE_SECRET=live-secret-value\n");
        editor.set_file_path(directory.path().join(".env").to_string_lossy().into_owned());
        let response = request(
            &mut editor,
            "env",
            "tools/call",
            json!({"name":"workspace_context", "arguments":{"include_git":false}}),
        )
        .await
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Content withheld"), "{text}");
        assert!(!text.contains("live-secret-value"), "{text}");
    }

    #[test]
    fn bridge_replies_keep_json_results_parseable_while_redacting() {
        let reply = tool_reply(
            json!(1),
            ToolResult::Success(r#"{"blocks":[{"content":"API_KEY=sk-secret-value"}]}"#.into()),
        );
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["blocks"][0]["content"], "API_KEY=[REDACTED]");
        let error = tool_reply(
            json!(2),
            ToolResult::Error("password: hunter2hunter2".into()),
        );
        assert_eq!(error["result"]["isError"], true);
        assert!(!error["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hunter2hunter2"));
    }

    #[tokio::test]
    async fn bridge_exposes_only_canonical_context_and_navigation_schemas() {
        let mut editor = editor();
        let _tx = attach(&mut editor);
        let initialized = request(&mut editor, "init", "initialize", json!({"protocolVersion":"2025-03-26", "capabilities":{}, "clientInfo":{"name":"test", "version":"1"}})).await.unwrap();
        assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
        let list = request(&mut editor, "list", "tools/list", json!({}))
            .await
            .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "debug_breakpoint",
                "debug_eval",
                "debug_reload",
                "debug_set_variable",
                "debug_start",
                "debug_state",
                "debug_step",
                "debug_stop",
                "debug_trace",
                "debug_watchpoint",
                "explain_with_codebase",
                "open_file",
                "read_diff",
                "show_custom_diff",
                "verify_change",
                "workspace_context"
            ]
        );
        let open_file_tool = tools
            .iter()
            .find(|tool| tool["name"] == "open_file")
            .unwrap();
        assert_eq!(
            open_file_tool["inputSchema"]["properties"]["create"]["const"],
            false
        );
        let debug_state_reply = request(
            &mut editor,
            "dbg-state",
            "tools/call",
            json!({"name": "debug_state", "arguments": {}}),
        )
        .await
        .unwrap();
        assert_ne!(debug_state_reply["result"]["isError"], true);
        assert!(debug_state_reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Debug Session: inactive"));
        for params in [
            json!({"name":"send_keys", "arguments":{"keys":":q!"}}),
            json!({"name":"open_file", "arguments":{"path":"new.rs", "create":true}}),
            json!({"name":"workspace_context", "arguments":{"session":"other-window"}}),
        ] {
            assert_eq!(
                request(&mut editor, "bad", "tools/call", params)
                    .await
                    .unwrap()["result"]["isError"],
                true
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn navigation_preserves_unsaved_buffers_and_stays_in_original_workspace() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("first.rs"), "fn main() {}\n").unwrap();
        std::fs::write(directory.path().join("second.rs"), "// Norsk 🦦\n").unwrap();
        let mut editor = editor();
        let _tx = attach(&mut editor);
        editor
            .ai_state
            .chat
            .as_mut()
            .unwrap()
            .external_agent
            .as_mut()
            .unwrap()
            .root = directory.path().canonicalize().unwrap();
        let mut result = request(
            &mut editor,
            "open",
            "tools/call",
            json!({"name":"open_file", "arguments":{"path":"first.rs"}}),
        )
        .await
        .unwrap();
        assert_eq!(result["result"]["isError"], false, "{result}");
        editor.buffer_mut().replace_all("// unsaved\n");
        let first = editor.buffer().id();
        result = request(
            &mut editor,
            "next",
            "tools/call",
            json!({"name":"open_file", "arguments":{"path":"second.rs"}}),
        )
        .await
        .unwrap();
        assert_eq!(result["result"]["isError"], false, "{result}");
        assert!(editor
            .buffers
            .iter()
            .any(|buffer| buffer.id() == first && buffer.rope().to_string().contains("unsaved")));
        let context = request(
            &mut editor,
            "context",
            "tools/call",
            json!({"name":"workspace_context"}),
        )
        .await
        .unwrap();
        assert!(context.to_string().contains("second.rs"));
        assert!(!context.to_string().contains("Workspace: unavailable"));
        let mut walkthrough = request(
            &mut editor,
            "code",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"code", "path":"second.rs", "start_line":1, "comment":"The file contains the example."}]}}),
        );
        let early = walkthrough.try_recv();
        assert!(
            early.is_err(),
            "Code walkthrough returned early instead of presenting: {early:?}"
        );
        assert!(editor.ai_chat_has_pending_code_explanation());
        assert!(editor.finish_code_explanation(false));
        assert_eq!(walkthrough.await.unwrap()["result"]["isError"], false);
        // A missing file and a directory fail without asking anyone.
        result = request(
            &mut editor,
            "missing",
            "tools/call",
            json!({"name":"open_file", "arguments":{"path":"missing.rs"}}),
        )
        .await
        .unwrap();
        assert_eq!(result["result"]["isError"], true);
        assert!(!editor.ai_chat_has_pending_tool_approval());
        #[cfg(unix)]
        {
            // A symlink escape is outside the workspace, so it asks too.
            let outside = tempfile::NamedTempFile::new().unwrap();
            std::os::unix::fs::symlink(outside.path(), directory.path().join("escape.rs")).unwrap();
            let mut pending = request(
                &mut editor,
                "escape",
                "tools/call",
                json!({"name":"open_file", "arguments":{"path":"escape.rs"}}),
            );
            assert!(pending.try_recv().is_err());
            assert!(editor.ai_chat_has_pending_tool_approval());
            assert!(editor.ai_chat_resolve_pending_tool_approval(false, false));
            result = pending.await.unwrap();
            assert_eq!(result["result"]["isError"], true);
        }
    }

    type OutsideFixture = (
        Editor,
        tokio::sync::mpsc::UnboundedSender<StreamChunk>,
        tempfile::TempDir,
        tempfile::TempDir,
        std::path::PathBuf,
    );

    fn outside_fixture() -> OutsideFixture {
        let workspace = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let file = elsewhere.path().join("notes 🦦.md");
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let mut editor = editor();
        let tx = attach(&mut editor);
        editor
            .ai_state
            .chat
            .as_mut()
            .unwrap()
            .external_agent
            .as_mut()
            .unwrap()
            .root = workspace.path().canonicalize().unwrap();
        let file = file.canonicalize().unwrap();
        (editor, tx, workspace, elsewhere, file)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn outside_open_waits_for_approval_then_opens_at_line() {
        let (mut editor, _tx, _workspace, _elsewhere, file) = outside_fixture();
        let generation = editor.ai_chat_attention_generation();
        let mut pending = request(
            &mut editor,
            "outside",
            "tools/call",
            json!({"name":"open_file", "arguments":{"path":file, "line":2}}),
        );
        assert!(pending.try_recv().is_err(), "answered before the user did");
        assert!(editor.ai_chat_attention_generation() > generation);
        assert!(!editor.ai_chat_pending_tool_approval_can_remember());
        let summary = editor.ai_chat_pending_tool_approval_summary().unwrap();
        assert!(summary.contains(&file.display().to_string()), "{summary}");
        assert!(summary.contains("outside the workspace"), "{summary}");
        assert_ne!(editor.buffer().file_path(), Some(file.to_str().unwrap()));

        assert!(editor.ai_chat_resolve_pending_tool_approval(true, false));
        let result = pending.await.unwrap();
        assert_eq!(result["result"]["isError"], false, "{result}");
        assert!(!editor.ai_chat_has_pending_tool_approval());
        assert_eq!(editor.buffer().file_path(), Some(file.to_str().unwrap()));
        assert_eq!(editor.buffer().cursor().line(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn outside_open_denied_leaves_the_editor_alone() {
        let (mut editor, _tx, _workspace, _elsewhere, file) = outside_fixture();
        let before = editor.buffer().id();
        let pending = request(
            &mut editor,
            "outside",
            "tools/call",
            json!({"name":"open_file", "arguments":{"path":file}}),
        );
        assert!(editor.ai_chat_resolve_pending_tool_approval(false, false));
        let result = pending.await.unwrap();
        assert_eq!(result["result"]["isError"], true);
        let text = result["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("denied"), "{text}");
        assert_eq!(editor.buffer().id(), before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn outside_open_yields_to_cancellation_and_to_claude_prompts() {
        let (mut editor, _tx, _workspace, _elsewhere, file) = outside_fixture();
        let open = |editor: &mut Editor, id: &str| {
            request(
                editor,
                id,
                "tools/call",
                json!({"name":"open_file", "arguments":{"path":file}}),
            )
        };
        // Claude withdrawing the MCP call withdraws the prompt.
        let _withdrawn = open(&mut editor, "first");
        editor.cancel_editor_mcp_request("other");
        assert!(editor.ai_chat_has_pending_tool_approval());
        editor.cancel_editor_mcp_request("first");
        assert!(!editor.ai_chat_has_pending_tool_approval());

        // A second open while one is pending is refused, not queued.
        let _first = open(&mut editor, "second");
        let refused = open(&mut editor, "third").await.unwrap();
        assert_eq!(refused["result"]["isError"], true);

        // Withdrawing Claude's own prompt leaves the editor request alone.
        _tx.send(StreamChunk::ExternalPermissionCancelled).unwrap();
        editor.poll_pending_ai_chat_job();
        assert!(editor.ai_chat_has_pending_tool_approval());
        assert!(!editor.external_permission_is_provider());

        // Claude's own permission prompt takes the slot and the open is answered.
        let (tx, _rx) = oneshot::channel();
        editor.receive_external_permission("Bash".into(), json!({"command":"ls"}), "".into(), tx);
        let superseded = _first.await.unwrap();
        assert_eq!(superseded["result"]["isError"], true);
        assert!(editor.external_permission_is_provider());
    }

    #[tokio::test]
    async fn walkthrough_waits_for_user_and_cancellation_is_correlated() {
        let mut editor = editor();
        let _tx = attach(&mut editor);
        let mut answer = request(
            &mut editor,
            "walk",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]}}),
        );
        assert!(answer.try_recv().is_err());
        assert!(editor.ai_chat_has_pending_code_explanation());
        editor.cancel_editor_mcp_request("different-request");
        assert!(editor.ai_chat_has_pending_code_explanation());
        editor.cancel_editor_mcp_request("walk");
        let result = answer.await.unwrap();
        assert!(result.to_string().contains("dismissed"));
        assert!(!editor.ai_chat_has_pending_code_explanation());
        let answer = request(
            &mut editor,
            "finish",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]}}),
        );
        assert!(editor.finish_code_explanation(false));
        assert!(answer.await.unwrap().to_string().contains("completed"));
    }

    #[tokio::test]
    async fn walkthrough_question_answers_in_current_turn_without_duplicate_queue() {
        let mut editor = editor();
        let tx = attach(&mut editor);
        let answer = request(
            &mut editor,
            "walk",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]}}),
        );
        assert!(editor.begin_code_explanation_question());
        for ch in "Why 🦦?".chars() {
            editor.insert_code_explanation_question_char(ch);
        }
        assert!(editor.submit_code_explanation_question().unwrap());
        assert!(answer.await.unwrap().to_string().contains("Why 🦦?"));
        assert!(editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .queued_inputs
            .is_empty());
        tx.send(StreamChunk::Content("Because.".into())).unwrap();
        editor.poll_pending_ai_chat_job();
        assert!(editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .pending_code_explanation
            .as_ref()
            .unwrap()
            .threads[0][0]
            .answer
            .contains("Because."));
    }
    #[tokio::test]
    async fn walkthrough_question_takes_paste_and_delete_home_end() {
        use crate::editor::{CodeExplanationDiscussionView, InputHandler};
        use crate::{KeyCode, KeyEvent, Modifiers};

        let mut editor = editor();
        let _tx = attach(&mut editor);
        let _answer = request(
            &mut editor,
            "walk",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]}}),
        );
        assert!(editor.begin_code_explanation_question());
        let key = |editor: &mut Editor, code| {
            InputHandler::handle_key_event(editor, KeyEvent::new(code, Modifiers::NONE)).unwrap();
        };
        let question = |editor: &Editor| match editor.ai_code_explanation_view().unwrap().discussion
        {
            CodeExplanationDiscussionView::Composing { input, cursor, .. } => (input, cursor),
            other => panic!("not composing: {other:?}"),
        };
        key(&mut editor, KeyCode::Char('a'));
        key(&mut editor, KeyCode::Char('b'));
        key(&mut editor, KeyCode::Left);

        // Paste goes into the question at its cursor, not the hidden chat draft.
        editor.handle_paste_event("X\r\nY").unwrap();
        assert_eq!(question(&editor), ("aX\nYb".to_string(), 4));
        assert_eq!(editor.ai_chat_input(), "");

        key(&mut editor, KeyCode::Home);
        assert_eq!(question(&editor).1, 3, "Home: start of the current line");
        key(&mut editor, KeyCode::Delete);
        assert_eq!(question(&editor), ("aX\nb".to_string(), 3));
        key(&mut editor, KeyCode::End);
        assert_eq!(question(&editor).1, 4, "End: end of the current line");
        key(&mut editor, KeyCode::Delete);
        assert_eq!(question(&editor).0, "aX\nb", "Delete at the end is a no-op");
    }

    #[tokio::test]
    async fn mcp_walkthrough_stream_preserves_native_history_and_replay() {
        let mut editor = editor();
        let stream = attach(&mut editor);
        let args = json!({"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]});
        stream
            .send(StreamChunk::ExternalToolStart(ToolCallInfo {
                id: "native-call".into(),
                name: "mcp__ovim__explain_with_codebase".into(),
                arguments: args.clone(),
            }))
            .unwrap();
        let (response, answer) = oneshot::channel();
        stream.send(StreamChunk::ExternalEditorRequest {
            id:"bridge-call".into(), request:json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":"explain_with_codebase", "arguments":args}}), response,
        }).unwrap();
        editor.poll_pending_ai_chat_job();
        assert!(editor.finish_code_explanation(false));
        let result = answer.await.unwrap();
        stream
            .send(StreamChunk::ExternalToolResult {
                id: "native-call".into(),
                content: result["result"]["content"].to_string(),
                error: false,
            })
            .unwrap();
        stream
            .send(StreamChunk::ExternalSession("native-session".into()))
            .unwrap();
        stream.send(StreamChunk::Done).unwrap();
        editor.poll_pending_ai_chat_job();
        assert!(editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .code_explanation_cache
            .iter()
            .any(|entry| entry.tool_call_id == "native-call"));
        assert!(editor.replay_code_explanation("native-call"));
        assert!(editor.ai_chat_has_pending_code_explanation());
    }
    #[tokio::test]
    async fn provider_failure_closes_pending_walkthrough_and_completes_response() {
        let mut editor = editor();
        let stream = attach(&mut editor);
        let answer = request(
            &mut editor,
            "walk",
            "tools/call",
            json!({"name":"explain_with_codebase", "arguments":{"steps":[{"type":"concept", "title":"Overview", "body":"One idea."}]}}),
        );
        stream
            .send(StreamChunk::Error("Provider disconnected".into()))
            .unwrap();
        editor.poll_pending_ai_chat_job();
        assert_eq!(answer.await.unwrap()["result"]["isError"], true);
        assert!(!editor.ai_chat_has_pending_code_explanation());
        assert!(editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .external_agent
            .is_none());
    }
}
