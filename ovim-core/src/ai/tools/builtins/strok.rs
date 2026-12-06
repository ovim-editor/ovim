//! Built-in `strok_vector` tool definition and bounded CLI executor.

use super::{resolve_project_relative_path, resolve_project_root, ToolExecutionContext};
use crate::ai::scope::RequiredScope;
use crate::ai::tools::{ParamType, SideEffect, ToolDefinition, ToolParam, ToolResult};
use crate::ai::truncate_utf8_with_notice;
use crate::ai::types::FileScope;
use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

pub(super) fn strok_vector_def() -> ToolDefinition {
    ToolDefinition {
        name: "strok_vector".to_string(),
        description: "Read Strøk authoring guidance or inspect and audit a project .strok file. Edit source with Ovim's revision-aware file tools; the Vector tab renders the in-memory buffer. This tool does not mutate files."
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
                name: "operation".to_string(),
                param_type: ParamType::StringEnum(
                    crate::ai::tools::StringEnum::new(["intro", "guide", "inspect", "audit"])
                        .expect("Strøk operations are non-empty"),
                ),
                required: true,
                description: "Read-only Strøk operation to run.".to_string(),
            },
            ToolParam {
                name: "path".to_string(),
                param_type: ParamType::FilePath,
                required: false,
                description: "Project-relative .strok file. Required for inspect and audit."
                    .to_string(),
            },
            ToolParam {
                name: "topic".to_string(),
                param_type: ParamType::StringEnum(
                    crate::ai::tools::StringEnum::new(["illustration", "icon", "logo", "diagram"])
                        .expect("Strøk guide topics are non-empty"),
                ),
                required: false,
                description: "Visual-quality topic. Required for guide.".to_string(),
            },
            ToolParam {
                name: "selector".to_string(),
                param_type: ParamType::String,
                required: false,
                description: "Optional shape or place name for inspect.".to_string(),
            },
        ],
    }
}

#[derive(Debug)]
pub(super) struct StrokVectorCommand {
    pub(super) project_root: std::path::PathBuf,
    pub(super) file: Option<std::path::PathBuf>,
    pub(super) in_memory_source: Option<String>,
    pub(super) arguments: Vec<String>,
}

pub(super) fn strok_vector_command(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> Result<StrokVectorCommand, ToolResult> {
    let operation = args
        .get("operation")
        .and_then(|value| value.as_str())
        .ok_or_else(|| ToolResult::Error("'operation' is required".to_string()))?;
    let project_root = resolve_project_root(ctx)?;

    let (file, in_memory_source, command) = match operation {
        "intro" => (None, None, vec!["agent-intro".to_string()]),
        "guide" => {
            let topic = args
                .get("topic")
                .and_then(|value| value.as_str())
                .filter(|topic| matches!(*topic, "illustration" | "icon" | "logo" | "diagram"))
                .ok_or_else(|| {
                    ToolResult::Error(
                        "'topic' is required for guide (illustration, icon, logo, or diagram)"
                            .to_string(),
                    )
                })?;
            (None, None, vec!["guide".to_string(), topic.to_string()])
        }
        "inspect" | "audit" => {
            let raw_path = args
                .get("path")
                .and_then(|value| value.as_str())
                .ok_or_else(|| ToolResult::Error(format!("'path' is required for {operation}")))?;
            let (path, _) = resolve_project_relative_path(raw_path, ctx)?;
            if !path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("strok"))
            {
                return Err(ToolResult::Error(
                    "Strøk inspection is limited to .strok files".to_string(),
                ));
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            let in_memory_source = ctx
                .open_buffers
                .get(&path)
                .or_else(|| ctx.open_buffers.get(&canonical))
                .cloned();
            if in_memory_source.is_none() && !path.is_file() {
                return Err(ToolResult::Error(format!(
                    "Strøk file does not exist: {raw_path}"
                )));
            }
            if in_memory_source
                .as_ref()
                .is_some_and(|source| source.len() > 4 * 1024 * 1024)
            {
                return Err(ToolResult::Error(
                    "The in-memory Strøk document exceeds the 4 MiB inspection limit".to_string(),
                ));
            }
            let mut command = vec![operation.to_string()];
            if operation == "inspect" {
                if let Some(selector) = args
                    .get("selector")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    if selector.len() > 4 * 1024 {
                        return Err(ToolResult::Error(
                            "Strøk selector exceeds 4 KiB".to_string(),
                        ));
                    }
                    command.push(selector.to_string());
                }
                command.extend(["--detail".to_string(), "structural".to_string()]);
            }
            command.push("--json".to_string());
            (Some(path), in_memory_source, command)
        }
        _ => {
            return Err(ToolResult::Error(format!(
                "unknown Strøk operation: {operation}"
            )))
        }
    };
    Ok(StrokVectorCommand {
        project_root,
        file,
        in_memory_source,
        arguments: command,
    })
}

pub(super) fn handle_strok_vector(
    args: &serde_json::Value,
    ctx: &ToolExecutionContext,
) -> ToolResult {
    let command = match strok_vector_command(args, ctx) {
        Ok(command) => command,
        Err(error) => return error,
    };
    let mut temporary = None;
    let file = if let Some(source) = command.in_memory_source.as_deref() {
        let mut file = match tempfile::Builder::new()
            .prefix("ovim-strok-inspect-")
            .suffix(".strok")
            .tempfile()
        {
            Ok(file) => file,
            Err(error) => {
                return ToolResult::Error(format!(
                    "failed to create in-memory Strøk snapshot: {error}"
                ))
            }
        };
        if let Err(error) = std::io::Write::write_all(&mut file, source.as_bytes()) {
            return ToolResult::Error(format!("failed to write in-memory Strøk snapshot: {error}"));
        }
        let path = file.path().to_path_buf();
        temporary = Some(file);
        Some(path)
    } else {
        command.file.clone()
    };
    let mut arguments = Vec::new();
    if let Some(file) = file {
        arguments.extend(["-f".to_string(), file.to_string_lossy().into_owned()]);
    }
    arguments.extend(command.arguments);
    let mut child = match std::process::Command::new("strok")
        .args(&arguments)
        .current_dir(command.project_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ToolResult::Error(
                "Strøk 0.2 or newer is not installed or `strok` is not on Ovim's PATH. Install it with `brew install adhvfed/tap/strok`.".to_string(),
            )
        }
        Err(error) => return ToolResult::Error(format!("failed to run Strøk: {error}")),
    };
    let stdout = child.stdout.take().expect("piped Strøk stdout");
    let stderr = child.stderr.take().expect("piped Strøk stderr");
    let stdout_task = std::thread::spawn(move || read_bounded_stream(stdout, 64 * 1024));
    let stderr_task = std::thread::spawn(move || read_bounded_stream(stderr, 16 * 1024));
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("Strøk command timed out after 15 seconds".to_string());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("failed waiting for Strøk: {error}"));
            }
        }
    };
    drop(temporary);
    let (stdout, stdout_truncated) = stdout_task.join().unwrap_or_default();
    let (stderr, stderr_truncated) = stderr_task.join().unwrap_or_default();
    let status = match status {
        Ok(status) => status,
        Err(error) => return ToolResult::Error(error),
    };

    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    let mut body = stdout.trim_end().to_string();
    if !stderr.trim().is_empty() {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str("stderr:\n");
        body.push_str(stderr.trim_end());
    }
    if stdout_truncated || stderr_truncated {
        body.push_str("\n[output truncated by Ovim]");
    }
    let body = truncate_utf8_with_notice(&body, 64 * 1024);
    if status.success() {
        ToolResult::Success(body)
    } else {
        ToolResult::Error(if body.is_empty() {
            "Strøk command failed with no output".to_string()
        } else {
            body
        })
    }
}

fn read_bounded_stream(mut reader: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut retained = Vec::with_capacity(limit.min(8 * 1024));
    let mut buffer = [0u8; 8 * 1024];
    let mut truncated = false;
    while let Ok(read) = reader.read(&mut buffer) {
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(retained.len());
        retained.extend_from_slice(&buffer[..read.min(remaining)]);
        truncated |= read > remaining;
    }
    (retained, truncated)
}
