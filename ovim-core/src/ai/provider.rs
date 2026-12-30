use crate::ai::chat_types::StreamChunk;
use crate::ai::config::{system_prompt_for_edit_format, AiProfileConfig};
use crate::ai::extract::extract_and_check_elision;
use crate::ai::prompt::interpolate;
use crate::ai::stream_parsers;
use crate::ai::types::{AiJobResult, AiProviderKind, AiRequest, ApiKeyConfig};
use anyhow::{anyhow, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub async fn request_ai_edit(
    profile: &AiProfileConfig,
    request: &AiRequest,
    registry: &HashMap<String, ApiKeyConfig>,
    prompts: &HashMap<String, String>,
    format_prompts: &HashMap<String, String>,
    project_context: &str,
) -> Result<AiJobResult> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .context("failed to create AI HTTP client")?;

    let retry_max = profile.retry.max;
    let mut extra_messages: Vec<Value> = Vec::new();
    let mut current_format = request.edit_format.clone();
    let base_prompt =
        resolve_edit_system_prompt(profile, prompts, format_prompts, request, &current_format);
    let mut current_system_prompt = append_project_context(&base_prompt, project_context);
    let mut last_error: Option<anyhow::Error> = None;

    for attempt in 0..=retry_max {
        // On final attempt with fallback configured: switch format and rebuild system prompt.
        if let (true, Some(fb_name)) = (
            attempt > 0 && attempt == retry_max,
            profile.retry.fallback.as_ref(),
        ) {
            current_format = crate::ai::parse_edit_format_str(fb_name);
            let base_prompt = resolve_edit_system_prompt(
                profile,
                prompts,
                format_prompts,
                request,
                &current_format,
            );
            current_system_prompt = append_project_context(&base_prompt, project_context);
            extra_messages.clear(); // fresh conversation for fallback format
        }

        let response_text = match profile.provider {
            AiProviderKind::ClaudeCode => {
                anyhow::bail!("Claude Code is an agent runtime; use AI chat")
            }
            AiProviderKind::OpenAi if profile.uses_openai_responses() => {
                let mut input = build_user_prompt(request);
                if !extra_messages.is_empty() {
                    input.push_str("\n\nPrevious response and correction request:\n");
                    input.push_str(&serde_json::to_string(&extra_messages)?);
                }
                super::openai_responses::request_text(
                    &client,
                    profile,
                    &read_api_key(profile, registry)?,
                    input,
                    &current_system_prompt,
                )
                .await?
            }
            AiProviderKind::Codex | AiProviderKind::CodexAppServer => {
                let mut input = build_user_prompt(request);
                if !extra_messages.is_empty() {
                    input.push_str("\n\nPrevious response and correction request:\n");
                    input.push_str(&serde_json::to_string(&extra_messages)?);
                }
                super::codex_app_server::request(
                    profile,
                    &input,
                    None,
                    &current_system_prompt,
                    request.file_path.as_deref(),
                    &[],
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .await?
            }
            AiProviderKind::OpenAi => {
                request_openai(
                    &client,
                    profile,
                    request,
                    &current_system_prompt,
                    registry,
                    &extra_messages,
                )
                .await?
            }
            AiProviderKind::Anthropic => {
                request_anthropic(
                    &client,
                    profile,
                    request,
                    &current_system_prompt,
                    registry,
                    &extra_messages,
                )
                .await?
            }
            AiProviderKind::Ollama => {
                request_ollama(
                    &client,
                    profile,
                    request,
                    &current_system_prompt,
                    registry,
                    &extra_messages,
                )
                .await?
            }
        };

        match extract_and_check_elision(&current_format, &response_text) {
            Ok((_extracted, elision)) if !elision.is_empty() && attempt < retry_max => {
                // Elision detected, still have retries — re-prompt with anti-elision instructions.
                let feedback = format!(
                    "Your response contained placeholders that omit code: {}. \
                     You MUST provide the complete replacement. Do not abbreviate with \
                     comments like '// ... rest' or '// remaining unchanged'. Output every line.",
                    elision.join("; "),
                );
                let retry_msgs = build_retry_messages(&response_text, &feedback, profile.provider);
                extra_messages.extend(retry_msgs);
                last_error = Some(anyhow!("elision detected"));
            }
            Ok((extracted, elision)) => {
                // Clean result, or retries exhausted — accept with optional warning.
                return Ok(AiJobResult {
                    replacement: extracted.replacement,
                    new_import_statements: extracted.new_import_statements,
                    log_lines: extracted.log_lines,
                    raw_output: response_text,
                    provider: profile.provider,
                    profile_name: profile.name.clone(),
                    model: profile.model.clone(),
                    retry_attempts: attempt,
                    elision_markers: elision,
                });
            }
            Err(e) if attempt < retry_max => {
                let format_hint = format_instructions_for(&current_format);
                let feedback = format!(
                    "Your response could not be parsed. Error: {}. Please respond with {}.",
                    e, format_hint,
                );
                let retry_msgs = build_retry_messages(&response_text, &feedback, profile.provider);
                extra_messages.extend(retry_msgs);
                last_error = Some(e);
            }
            Err(e) => {
                last_error = Some(e);
            }
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow!("retry exhausted")))
}

// ---------------------------------------------------------------------------
// System prompt resolution
// ---------------------------------------------------------------------------

/// Resolve the system prompt for edit mode, following the priority chain:
/// 1. `profile.edit_prompt` — per-profile override, interpolated
/// 2. `prompts["selection_{format}"]` — per-format global template, interpolated
/// 3. `prompts["edit"]` — catch-all global template, interpolated (backward compat)
/// 4. `format_prompts[format_name]` — from format registry (Lua formats)
/// 5. `profile.system_prompt` — raw string, no interpolation (backward compat)
/// 6. `system_prompt_for_edit_format()` — hardcoded fallback
fn resolve_edit_system_prompt(
    profile: &AiProfileConfig,
    prompts: &HashMap<String, String>,
    format_prompts: &HashMap<String, String>,
    request: &AiRequest,
    format: &crate::ai::types::EditFormat,
) -> String {
    let file = request.file_path.as_deref().unwrap_or("[No Name]");
    let language = request.language_id.as_deref().unwrap_or("plain_text");
    let vars = HashMap::from([
        ("file", file),
        ("language", language),
        ("selection", request.selected_text.as_str()),
        ("instruction", request.prompt.as_str()),
    ]);

    if let Some(ref template) = profile.edit_prompt {
        return interpolate(template, &vars);
    }

    // Per-format prompt key: "selection_codeblock", "selection_json", etc.
    let format_key = format!("selection_{}", format);
    if let Some(template) = prompts.get(&format_key) {
        return interpolate(template, &vars);
    }

    // Catch-all "edit" key (backward compat)
    if let Some(template) = prompts.get("edit") {
        return interpolate(template, &vars);
    }

    // Format-specific prompt from vim.ai.formats.register()
    let format_name = match format {
        crate::ai::types::EditFormat::Lua(name) => Some(name.as_str()),
        _ => None,
    };
    if let Some(name) = format_name {
        if let Some(prompt) = format_prompts.get(name) {
            return interpolate(prompt, &vars);
        }
    }

    if let Some(ref sp) = profile.system_prompt {
        return sp.clone();
    }

    system_prompt_for_edit_format(format).to_string()
}

/// Resolve the system prompt for chat mode, following the priority chain:
/// 1. `chat.opts.system_prompt` — per-session override (handled by caller)
/// 2. `profile.chat_prompt` — per-profile override, interpolated
/// 3. `prompts["chat"]` — global template, interpolated
/// 4. fallback built by caller (`build_chat_system_prompt`)
pub(crate) fn resolve_chat_system_prompt(
    profile: &AiProfileConfig,
    prompts: &HashMap<String, String>,
    file: &str,
    language: &str,
) -> Option<String> {
    let vars = HashMap::from([
        ("file", file),
        ("language", language),
        ("selection", ""),
        ("instruction", ""),
    ]);

    if let Some(ref template) = profile.chat_prompt {
        return Some(interpolate(template, &vars));
    }

    if let Some(template) = prompts.get("chat") {
        return Some(interpolate(template, &vars));
    }

    None
}

/// Append project context to a system prompt. Returns the original prompt
/// unchanged when `project_context` is empty.
pub(crate) fn append_project_context(system_prompt: &str, project_context: &str) -> String {
    if project_context.is_empty() {
        return system_prompt.to_string();
    }
    format!("{system_prompt}\n\n## Project Context\n{project_context}")
}

// ---------------------------------------------------------------------------
// Per-provider helpers: URL, headers, common body params
// ---------------------------------------------------------------------------

/// Build the API endpoint URL for the given provider.
fn provider_url(profile: &AiProfileConfig) -> String {
    let (default_base, path) = match profile.provider {
        AiProviderKind::ClaudeCode | AiProviderKind::Codex | AiProviderKind::CodexAppServer => {
            ("", "")
        }
        AiProviderKind::OpenAi => ("https://api.openai.com/v1", "/chat/completions"),
        AiProviderKind::Anthropic => ("https://api.anthropic.com", "/v1/messages"),
        AiProviderKind::Ollama => ("http://127.0.0.1:11434", "/api/chat"),
    };
    let base = profile.base_url.as_deref().unwrap_or(default_base);
    format!("{}{}", base.trim_end_matches('/'), path)
}

/// Build HTTP headers for the given provider (reads API key from env when needed).
fn provider_headers(
    profile: &AiProfileConfig,
    registry: &HashMap<String, ApiKeyConfig>,
) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    match profile.provider {
        AiProviderKind::ClaudeCode | AiProviderKind::Codex | AiProviderKind::CodexAppServer => {}
        AiProviderKind::OpenAi => {
            let api_key = read_api_key(profile, registry)?;
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {api_key}"))
                    .context("invalid OpenAI API key")?,
            );
        }
        AiProviderKind::Anthropic => {
            let api_key = read_api_key(profile, registry)?;
            headers.insert(
                "x-api-key",
                HeaderValue::from_str(&api_key).context("invalid Anthropic API key")?,
            );
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        AiProviderKind::Ollama => {
            // Ollama doesn't need authentication headers.
        }
    }
    Ok(headers)
}

/// Provider label for error messages.
fn provider_label(provider: AiProviderKind) -> &'static str {
    match provider {
        AiProviderKind::ClaudeCode => "Claude Code",
        AiProviderKind::Codex | AiProviderKind::CodexAppServer => "Codex app-server",
        AiProviderKind::OpenAi => "OpenAI",
        AiProviderKind::Anthropic => "Anthropic",
        AiProviderKind::Ollama => "Ollama",
    }
}

/// Apply common optional params (temperature, max_tokens, tools) to a JSON body.
fn apply_optional_params(body: &mut Value, profile: &AiProfileConfig, tools: Option<&[Value]>) {
    if profile.uses_claude_5_api() {
        body["output_config"] = json!({ "effort": profile.resolve_reasoning_effort(None) });
    } else if let Some(temp) = profile.temperature {
        match profile.provider {
            AiProviderKind::Ollama => {
                body["options"] = json!({ "temperature": temp });
            }
            AiProviderKind::ClaudeCode | AiProviderKind::Codex | AiProviderKind::CodexAppServer => {
            }
            _ => {
                body["temperature"] = json!(temp);
            }
        }
    }
    if let Some(max_tokens) = profile.max_tokens {
        // GPT-5+ models require max_completion_tokens instead of max_tokens.
        let key = match profile.provider {
            AiProviderKind::OpenAi => "max_completion_tokens",
            _ => "max_tokens",
        };
        body[key] = json!(max_tokens);
    }
    // Chat Completions takes a top-level effort. Reasoning rejects sampling parameters.
    if profile.provider == AiProviderKind::OpenAi {
        if let Some(ref effort) = profile.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
            if effort != "none" {
                body.as_object_mut().unwrap().remove("temperature");
                body.as_object_mut().unwrap().remove("top_p");
            }
        }
    }

    // OpenAI verbosity (5.2+ parameter).
    if profile.provider == AiProviderKind::OpenAi {
        if let Some(ref verbosity) = profile.verbosity {
            body["text"] = json!({ "verbosity": verbosity });
        }
    }

    if let Some(tools) = tools {
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
    }
}

// ---------------------------------------------------------------------------
// Single-shot request functions (one user prompt → one response)
// ---------------------------------------------------------------------------

async fn request_openai(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    request: &AiRequest,
    system_prompt: &str,
    registry: &HashMap<String, ApiKeyConfig>,
    extra_messages: &[Value],
) -> Result<String> {
    let url = provider_url(profile);
    let headers = provider_headers(profile, registry)?;

    let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
    messages.push(json!({ "role": "user", "content": build_user_prompt(request) }));
    messages.extend_from_slice(extra_messages);

    let mut body = json!({ "model": profile.model, "messages": messages });
    // When expecting JSON, ask the API to enforce valid JSON output.
    if request.edit_format == crate::ai::types::EditFormat::Json {
        body["response_format"] = json!({ "type": "json_object" });
    }
    apply_optional_params(&mut body, profile, None);

    let label = provider_label(profile.provider);
    let value = client
        .post(url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("{label} request failed"))?
        .error_for_status()
        .with_context(|| format!("{label} returned error status"))?
        .json::<Value>()
        .await
        .with_context(|| format!("failed to decode {label} response"))?;

    parse_openai_content(&value).context("invalid OpenAI response payload")
}

async fn request_anthropic(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    request: &AiRequest,
    system_prompt: &str,
    registry: &HashMap<String, ApiKeyConfig>,
    extra_messages: &[Value],
) -> Result<String> {
    let url = provider_url(profile);
    let headers = provider_headers(profile, registry)?;

    let mut messages = vec![json!({ "role": "user", "content": build_user_prompt(request) })];
    messages.extend_from_slice(extra_messages);

    let mut body = json!({
        "model": profile.model,
        "max_tokens": profile.max_tokens.unwrap_or(2048),
        "messages": messages,
        "system": system_prompt,
    });
    apply_optional_params(&mut body, profile, None);

    let label = provider_label(profile.provider);
    let value = client
        .post(url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("{label} request failed"))?
        .error_for_status()
        .with_context(|| format!("{label} returned error status"))?
        .json::<Value>()
        .await
        .with_context(|| format!("failed to decode {label} response"))?;

    parse_anthropic_content(&value)
}

async fn request_ollama(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    request: &AiRequest,
    system_prompt: &str,
    registry: &HashMap<String, ApiKeyConfig>,
    extra_messages: &[Value],
) -> Result<String> {
    let url = provider_url(profile);
    let headers = provider_headers(profile, registry)?;

    let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
    messages.push(json!({ "role": "user", "content": build_user_prompt(request) }));
    messages.extend_from_slice(extra_messages);

    let mut body = json!({ "model": profile.model, "stream": false, "messages": messages });
    apply_optional_params(&mut body, profile, None);

    let label = provider_label(profile.provider);
    let value = client
        .post(url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("{label} request failed"))?
        .error_for_status()
        .with_context(|| format!("{label} returned error status"))?
        .json::<Value>()
        .await
        .with_context(|| format!("failed to decode {label} response"))?;

    parse_ollama_content(&value)
}

// ---------------------------------------------------------------------------
// Multi-turn streaming chat API
// ---------------------------------------------------------------------------

pub async fn stream_ai_chat(
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    working_file_path: Option<&str>,
    session_key: Option<&str>,
    turn_context: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
) -> Result<()> {
    stream_ai_chat_with_codex_session(
        profile,
        messages,
        system_prompt,
        working_file_path,
        session_key,
        turn_context,
        tools,
        tx,
        registry,
        None,
        None,
    )
    .await
}

/// Child-agent variant of the shared stream path. Unlike root chat, an EOF
/// without a provider terminal marker is an error because a truncated tool or
/// handoff must never be accepted as completion.
pub(crate) async fn stream_ai_chat_strict(
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    working_file_path: Option<&str>,
    session_key: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
) -> Result<()> {
    stream_ai_chat_inner(
        profile,
        messages,
        system_prompt,
        working_file_path,
        session_key,
        None,
        tools,
        tx,
        registry,
        None,
        None,
        true,
    )
    .await
}

pub(crate) async fn stream_ai_chat_with_codex_session(
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    working_file_path: Option<&str>,
    session_key: Option<&str>,
    turn_context: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
    durable_codex_session: Option<super::codex_app_server::DurableCodexSession>,
    codex_steer_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::ai::chat_types::ProviderSteerUpdate>,
    >,
) -> Result<()> {
    stream_ai_chat_inner(
        profile,
        messages,
        system_prompt,
        working_file_path,
        session_key,
        turn_context,
        tools,
        tx,
        registry,
        durable_codex_session,
        codex_steer_rx,
        false,
    )
    .await
}

async fn stream_ai_chat_inner(
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    working_file_path: Option<&str>,
    session_key: Option<&str>,
    turn_context: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
    durable_codex_session: Option<super::codex_app_server::DurableCodexSession>,
    codex_steer_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::ai::chat_types::ProviderSteerUpdate>,
    >,
    strict_stream: bool,
) -> Result<()> {
    // No timeout — streaming connections are long-lived.
    let client = reqwest::Client::builder()
        .build()
        .context("failed to create AI HTTP client")?;

    match profile.provider {
        AiProviderKind::ClaudeCode => {
            anyhow::bail!("Claude Code requires the external agent runtime")
        }
        AiProviderKind::Codex | AiProviderKind::CodexAppServer => {
            super::codex_inference::stream(super::codex_inference::CodexInferenceRequest {
                profile,
                messages,
                system_prompt,
                working_file_path,
                session_key,
                turn_context,
                tools,
                tx,
                durable_session: durable_codex_session,
                steer_rx: codex_steer_rx,
            })
            .await
        }
        AiProviderKind::OpenAi if profile.uses_openai_responses() => {
            super::openai_responses::stream(
                &client,
                profile,
                &read_api_key(profile, registry)?,
                messages,
                system_prompt,
                tools,
                tx,
            )
            .await
        }
        AiProviderKind::OpenAi => {
            stream_openai_chat(
                &client,
                profile,
                messages,
                system_prompt,
                tools,
                tx,
                registry,
                strict_stream,
            )
            .await
        }
        AiProviderKind::Anthropic => {
            stream_anthropic_chat(
                &client,
                profile,
                messages,
                system_prompt,
                tools,
                tx,
                registry,
                strict_stream,
            )
            .await
        }
        AiProviderKind::Ollama => {
            stream_ollama_chat(
                &client,
                profile,
                messages,
                system_prompt,
                tools,
                tx,
                registry,
                strict_stream,
            )
            .await
        }
    }
}

/// Serialize chat messages to OpenAI format.
fn chat_messages_to_openai_json(messages: &[super::chat_types::ChatMessage]) -> Vec<Value> {
    use super::chat_types::ChatRole;
    use base64::Engine;
    let mut result: Vec<Value> = messages
        .iter()
        .filter(|m| m.role != ChatRole::Error && m.role != ChatRole::Thinking)
        .map(|m| match m.role {
            ChatRole::User => {
                if m.images.is_empty() {
                    json!({ "role": "user", "content": m.content })
                } else {
                    let mut content = Vec::new();
                    if !m.content.is_empty() {
                        content.push(json!({ "type": "text", "text": m.content }));
                    }
                    for image in &m.images {
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&image.data);
                        content.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{encoded}", image.mime_type),
                            }
                        }));
                    }
                    json!({ "role": "user", "content": content })
                }
            }
            ChatRole::Assistant => {
                if m.tool_calls.is_empty() {
                    json!({ "role": "assistant", "content": m.content })
                } else {
                    let tc: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    let mut msg = json!({ "role": "assistant", "tool_calls": tc });
                    if !m.content.is_empty() {
                        msg["content"] = json!(m.content);
                    }
                    msg
                }
            }
            ChatRole::Tool => {
                json!({
                    "role": "tool",
                    "content": m.content,
                    "tool_call_id": m.tool_call_id.as_deref().unwrap_or(""),
                })
            }
            ChatRole::Error | ChatRole::Thinking => unreachable!(),
        })
        .collect();
    repair_dangling_openai_tool_calls(&mut result);
    result
}

/// Inject a synthetic tool message for every assistant `tool_calls` entry that
/// has no matching `role: tool` response. Cancelled or interrupted turns can
/// commit the assistant message without results, and OpenAI-style endpoints
/// reject such requests.
fn repair_dangling_openai_tool_calls(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let ids: Vec<String> = if messages[i]["role"] == "assistant" {
            messages[i]["tool_calls"]
                .as_array()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| call["id"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut present = std::collections::HashSet::new();
        while j < messages.len() && messages[j]["role"] == "tool" {
            if let Some(id) = messages[j]["tool_call_id"].as_str() {
                present.insert(id.to_string());
            }
            j += 1;
        }
        for id in ids {
            if present.contains(&id) {
                continue;
            }
            messages.insert(
                j,
                json!({
                    "role": "tool",
                    "content": "cancelled before execution",
                    "tool_call_id": id,
                }),
            );
            j += 1;
        }
        i = j;
    }
}

/// Same repair as [`repair_dangling_openai_tool_calls`], keyed by function
/// name because Ollama tool responses carry `tool_name` instead of an id.
fn repair_dangling_ollama_tool_calls(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let names: Vec<String> = if messages[i]["role"] == "assistant" {
            messages[i]["tool_calls"]
                .as_array()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| call["function"]["name"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if names.is_empty() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut remaining = names;
        while j < messages.len() && messages[j]["role"] == "tool" {
            if let Some(name) = messages[j]["tool_name"].as_str() {
                if let Some(pos) = remaining.iter().position(|n| n == name) {
                    remaining.remove(pos);
                }
            }
            j += 1;
        }
        for name in remaining {
            messages.insert(
                j,
                json!({
                    "role": "tool",
                    "content": "cancelled before execution",
                    "tool_name": name,
                }),
            );
            j += 1;
        }
        i = j;
    }
}

/// Serialize chat messages to Ollama native `/api/chat` format.
///
/// Key differences from OpenAI:
/// - Tool response messages use `tool_name` instead of `tool_call_id`
/// - Function arguments are objects, not stringified JSON
fn chat_messages_to_ollama_json(messages: &[super::chat_types::ChatMessage]) -> Vec<Value> {
    use super::chat_types::ChatRole;
    use base64::Engine;

    // Build a map from tool_call_id → tool_name so we can emit `tool_name`
    // on Tool role messages (Ollama doesn't use `tool_call_id`).
    let mut id_to_name: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for m in messages {
        if m.role == ChatRole::Assistant {
            for tc in &m.tool_calls {
                id_to_name.insert(&tc.id, &tc.name);
            }
        }
    }

    let mut result: Vec<Value> = messages
        .iter()
        .filter(|m| m.role != ChatRole::Error && m.role != ChatRole::Thinking)
        .map(|m| match m.role {
            ChatRole::User => {
                let mut message = json!({ "role": "user", "content": m.content });
                if !m.images.is_empty() {
                    message["images"] = json!(m
                        .images
                        .iter()
                        .map(|image| base64::engine::general_purpose::STANDARD.encode(&image.data))
                        .collect::<Vec<_>>());
                }
                message
            }
            ChatRole::Assistant => {
                if m.tool_calls.is_empty() {
                    json!({ "role": "assistant", "content": m.content })
                } else {
                    let tc: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments,
                                }
                            })
                        })
                        .collect();
                    let mut msg = json!({ "role": "assistant", "tool_calls": tc });
                    if !m.content.is_empty() {
                        msg["content"] = json!(m.content);
                    }
                    msg
                }
            }
            ChatRole::Tool => {
                let tool_name = m
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| id_to_name.get(id).copied())
                    .unwrap_or("");
                json!({
                    "role": "tool",
                    "content": m.content,
                    "tool_name": tool_name,
                })
            }
            ChatRole::Error | ChatRole::Thinking => unreachable!(),
        })
        .collect();
    repair_dangling_ollama_tool_calls(&mut result);
    result
}

/// Serialize chat messages to Anthropic format.
fn chat_messages_to_anthropic_json(messages: &[super::chat_types::ChatMessage]) -> Vec<Value> {
    use super::chat_types::ChatRole;
    use base64::Engine;

    // Anthropic expects tool results as user messages containing tool_result blocks.
    // We need to merge consecutive Tool messages into a single user message.
    let filtered: Vec<_> = messages
        .iter()
        .filter(|m| m.role != ChatRole::Error && m.role != ChatRole::Thinking)
        .collect();

    let mut result = Vec::new();
    let mut i = 0;
    while i < filtered.len() {
        let m = filtered[i];
        match m.role {
            ChatRole::User => {
                if m.images.is_empty() {
                    result.push(json!({ "role": "user", "content": m.content }));
                } else {
                    let mut blocks = Vec::new();
                    for image in &m.images {
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": image.mime_type,
                                "data": base64::engine::general_purpose::STANDARD.encode(&image.data),
                            }
                        }));
                    }
                    if !m.content.is_empty() {
                        blocks.push(json!({ "type": "text", "text": m.content }));
                    }
                    result.push(json!({ "role": "user", "content": blocks }));
                }
            }
            ChatRole::Assistant => {
                let mut content_blocks = Vec::new();
                if !m.content.is_empty() {
                    content_blocks.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    content_blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": tc.arguments,
                    }));
                }
                if content_blocks.is_empty() {
                    content_blocks.push(json!({ "type": "text", "text": "" }));
                }
                result.push(json!({ "role": "assistant", "content": content_blocks }));
            }
            ChatRole::Tool => {
                // Collect consecutive Tool messages into one user message
                let mut tool_result_blocks = Vec::new();
                while i < filtered.len() && filtered[i].role == ChatRole::Tool {
                    let tm = filtered[i];
                    tool_result_blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tm.tool_call_id.as_deref().unwrap_or(""),
                        "content": tm.content,
                    }));
                    i += 1;
                }
                result.push(json!({ "role": "user", "content": tool_result_blocks }));
                continue; // Skip the i += 1 at the end
            }
            ChatRole::Error | ChatRole::Thinking => {}
        }
        i += 1;
    }
    repair_dangling_anthropic_tool_uses(&mut result);
    result
}

/// Inject a synthetic `tool_result` for every assistant `tool_use` block with
/// no matching result in the following user message. Cancelled or interrupted
/// turns can commit the `tool_use` without a result, and Anthropic rejects
/// such requests with a 400.
fn repair_dangling_anthropic_tool_uses(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let ids: Vec<String> = if messages[i]["role"] == "assistant" {
            messages[i]["content"]
                .as_array()
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|block| block["type"] == "tool_use")
                        .filter_map(|block| block["id"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            i += 1;
            continue;
        }
        let next_has_tool_results = messages.get(i + 1).is_some_and(|m| {
            m["role"] == "user"
                && m["content"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
        });
        let present: std::collections::HashSet<String> = if next_has_tool_results {
            messages[i + 1]["content"]
                .as_array()
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|block| block["type"] == "tool_result")
                        .filter_map(|block| block["tool_use_id"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            std::collections::HashSet::new()
        };
        let synthetic: Vec<Value> = ids
            .into_iter()
            .filter(|id| !present.contains(id))
            .map(|id| {
                json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": "cancelled before execution",
                })
            })
            .collect();
        if !synthetic.is_empty() {
            if next_has_tool_results {
                if let Some(blocks) = messages[i + 1]["content"].as_array_mut() {
                    blocks.extend(synthetic);
                }
            } else {
                messages.insert(i + 1, json!({ "role": "user", "content": synthetic }));
            }
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// Streaming chat functions (multi-turn → streamed response)
// ---------------------------------------------------------------------------

/// Send a streaming POST and return the pinned byte stream.
async fn send_streaming(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    body: &Value,
    registry: &HashMap<String, ApiKeyConfig>,
) -> Result<
    std::pin::Pin<
        Box<dyn futures_core::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>,
    >,
> {
    let url = provider_url(profile);
    let headers = provider_headers(profile, registry)?;
    let label = provider_label(profile.provider);

    let response = client
        .post(url)
        .headers(headers)
        .json(body)
        .send()
        .await
        .with_context(|| format!("{label} request failed"))?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        // Try to extract the error message from the JSON response body.
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(String::from))
            .unwrap_or(body);
        anyhow::bail!("{label} returned {status}: {detail}");
    }

    Ok(Box::pin(response.bytes_stream()))
}

async fn stream_openai_chat(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
    strict_stream: bool,
) -> Result<()> {
    let sys = system_prompt.or(profile.system_prompt.as_deref());
    let mut api_messages = Vec::new();
    if let Some(sp) = sys {
        api_messages.push(json!({ "role": "system", "content": sp }));
    }
    api_messages.extend(chat_messages_to_openai_json(messages));

    let mut body = json!({
        "model": profile.model,
        "messages": api_messages,
        "stream": true,
    });
    apply_optional_params(&mut body, profile, tools);

    let stream = send_streaming(client, profile, &body, registry).await?;
    if strict_stream {
        stream_parsers::parse_openai_stream_strict(stream, tx).await;
    } else {
        stream_parsers::parse_openai_stream(stream, tx).await;
    }
    Ok(())
}

/// Output budget for a chat turn when the profile sets none. Thinking models
/// spend max_tokens on reasoning before the reply or a tool call.
const ANTHROPIC_CHAT_MAX_TOKENS: u32 = 16384;

async fn stream_anthropic_chat(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
    strict_stream: bool,
) -> Result<()> {
    let mut body = json!({
        "model": profile.model,
        "max_tokens": profile.max_tokens.unwrap_or(ANTHROPIC_CHAT_MAX_TOKENS),
        "messages": chat_messages_to_anthropic_json(messages),
        "stream": true,
    });
    let sys = system_prompt.or(profile.system_prompt.as_deref());
    if let Some(sp) = sys {
        body["system"] = json!(sp);
    }
    apply_optional_params(&mut body, profile, tools);

    let stream = send_streaming(client, profile, &body, registry).await?;
    if strict_stream {
        stream_parsers::parse_anthropic_stream_strict(stream, tx).await;
    } else {
        stream_parsers::parse_anthropic_stream(stream, tx).await;
    }
    Ok(())
}

async fn stream_ollama_chat(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    messages: &[super::chat_types::ChatMessage],
    system_prompt: Option<&str>,
    tools: Option<&[serde_json::Value]>,
    tx: UnboundedSender<StreamChunk>,
    registry: &HashMap<String, ApiKeyConfig>,
    strict_stream: bool,
) -> Result<()> {
    let sys = system_prompt.or(profile.system_prompt.as_deref());
    let mut api_messages = Vec::new();
    if let Some(sp) = sys {
        api_messages.push(json!({ "role": "system", "content": sp }));
    }
    api_messages.extend(chat_messages_to_ollama_json(messages));

    let mut body = json!({
        "model": profile.model,
        "stream": true,
        "messages": api_messages,
    });
    apply_optional_params(&mut body, profile, tools);

    let stream = send_streaming(client, profile, &body, registry).await?;
    if strict_stream {
        stream_parsers::parse_ollama_stream_strict(stream, tx).await;
    } else {
        stream_parsers::parse_ollama_stream(stream, tx).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Response parsing helpers
// ---------------------------------------------------------------------------

fn parse_openai_content(value: &Value) -> Result<String> {
    let content = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .ok_or_else(|| anyhow!("missing choices[0].message.content"))?;

    if let Some(text) = content.as_str() {
        return Ok(text.to_string());
    }

    if let Some(items) = content.as_array() {
        let mut output = String::new();
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                output.push_str(text);
            }
        }
        if !output.is_empty() {
            return Ok(output);
        }
    }

    Err(anyhow!("unexpected OpenAI content type"))
}

fn parse_anthropic_content(value: &Value) -> Result<String> {
    let text = value["content"]
        .as_array()
        .context("missing Anthropic response content")?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<String>();
    if text.is_empty() {
        anyhow::bail!("missing text in Anthropic response");
    }
    Ok(text)
}

fn parse_ollama_content(value: &Value) -> Result<String> {
    value
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("missing message.content in Ollama response"))
}

fn read_api_key(
    profile: &AiProfileConfig,
    registry: &HashMap<String, ApiKeyConfig>,
) -> Result<String> {
    read_api_key_with(profile, registry, &read_env_var_with_diagnostics)
}

fn read_api_key_with(
    profile: &AiProfileConfig,
    registry: &HashMap<String, ApiKeyConfig>,
    read_env: &dyn Fn(&str) -> Result<String>,
) -> Result<String> {
    // If the profile references a named key in the registry, resolve it.
    if let Some(key_name) = &profile.api_key {
        let key_config = registry.get(key_name).ok_or_else(|| {
            anyhow!(
                "API key '{}' referenced by profile '{}' is not registered \
                 (call vim.api_keys.register('{}', {{ env_var = ... }}))",
                key_name,
                profile.name,
                key_name,
            )
        })?;
        return resolve_api_key_config(key_name, key_config, read_env);
    }

    // Fallback: use api_key_env (existing behavior).
    let env_var_name: String = match &profile.api_key_env {
        Some(name) if !name.is_empty() => name.clone(),
        _ => super::config::default_api_key_env(profile.provider).ok_or_else(|| {
            anyhow!(
                "no API key environment variable configured for provider {} \
                 (set api_key_env in your profile or export the default env var)",
                profile.provider
            )
        })?,
    };

    read_env(&env_var_name)
}

/// Resolve an API key from a registry entry: try env_var first, then file.
fn resolve_api_key_config(
    key_name: &str,
    config: &ApiKeyConfig,
    read_env: &dyn Fn(&str) -> Result<String>,
) -> Result<String> {
    if let Some(ref env_var) = config.env_var {
        if let Ok(val) = read_env(env_var) {
            return Ok(val);
        }
        // If file is also set, fall through to try it.
        if config.file.is_none() {
            return read_env(env_var);
        }
    }

    if let Some(ref file_path) = config.file {
        let content = std::fs::read_to_string(file_path).with_context(|| {
            format!(
                "failed to read API key file '{}' for key '{}'",
                file_path, key_name
            )
        })?;
        let trimmed = content.trim().to_string();
        if trimmed.is_empty() {
            anyhow::bail!(
                "API key file '{}' for key '{}' is empty",
                file_path,
                key_name
            );
        }
        return Ok(trimmed);
    }

    // Should not reach here because setup_api_keys_api validates at least one is set,
    // but handle it defensively.
    anyhow::bail!("API key '{}' has no env_var or file configured", key_name)
}

/// Read an environment variable, providing helpful diagnostics on failure.
fn read_env_var_with_diagnostics(env_var_name: &str) -> Result<String> {
    std::env::var(env_var_name).with_context(|| {
        let related: Vec<String> = std::env::vars()
            .filter(|(k, _)| {
                k.contains("OPENAI")
                    || k.contains("ANTHROPIC")
                    || k.contains("OVIM")
                    || k.contains("API_KEY")
            })
            .map(|(k, _)| k)
            .collect();
        let hint = if related.is_empty() {
            "no related env vars visible to this process (OPENAI/ANTHROPIC/OVIM/API_KEY)"
                .to_string()
        } else {
            format!("env vars visible to process: {}", related.join(", "))
        };
        format!(
            "environment variable {env_var_name} is not set — {hint}. \
             Export it in your shell before launching ovim."
        )
    })
}

fn build_user_prompt(request: &AiRequest) -> String {
    let language = request.language_id.as_deref().unwrap_or("plain_text");
    let file_path = request.file_path.as_deref().unwrap_or("[No Name]");
    let mut prompt = format!(
        "Edit the selected text based on the instruction.\n\
Instruction:\n{}\n\n\
File: {}\n\
Language: {}\n\n\
Selected text:\n```{}\n{}\n```",
        request.prompt, file_path, language, language, request.selected_text
    );

    if let Some(context_pack) = &request.context_pack {
        if !context_pack.symbol_facts.is_empty() {
            prompt.push_str("\n\nNearby symbols:\n");
            for symbol in context_pack.symbol_facts.iter().take(12) {
                prompt.push_str(&format!(
                    "- {} [{}] at {}:{}\n",
                    symbol.name, symbol.kind, symbol.line, symbol.character
                ));
            }
        }

        if !context_pack.diagnostics.is_empty() {
            prompt.push_str("\nDiagnostics overlapping selection:\n");
            for diag in context_pack.diagnostics.iter().take(12) {
                let severity = diag.severity.as_deref().unwrap_or("unknown");
                prompt.push_str(&format!(
                    "- {} ({} at {}:{}-{})\n",
                    diag.message, severity, diag.line, diag.start_character, diag.end_character
                ));
            }
        }

        for slice in context_pack.surrounding.iter().take(3) {
            let slice_language = slice.language.as_deref().unwrap_or(language);
            prompt.push_str(&format!(
                "\nContext slice [{} lines {}-{}]:\n```{}\n{}\n```",
                slice.label, slice.start_line, slice.end_line, slice_language, slice.content
            ));
        }

        for slice in context_pack.related_slices.iter().take(3) {
            let slice_language = slice.language.as_deref().unwrap_or(language);
            prompt.push_str(&format!(
                "\nRelated slice [{} lines {}-{}]:\n```{}\n{}\n```",
                slice.label, slice.start_line, slice.end_line, slice_language, slice.content
            ));
        }
    }

    prompt
}

// ---------------------------------------------------------------------------
// Retry helpers
// ---------------------------------------------------------------------------

/// Return a short description of the expected response format for retry feedback.
fn format_instructions_for(format: &crate::ai::types::EditFormat) -> &'static str {
    use crate::ai::types::EditFormat;
    match format {
        EditFormat::Json => "a valid JSON object with a \"replacement\" field",
        EditFormat::Codeblock => "your code inside a single fenced code block (```)",
        EditFormat::Raw => "the replacement text directly",
        _ => "the replacement text in the expected format",
    }
}

/// Build provider-appropriate retry messages (assistant echo + user feedback).
fn build_retry_messages(
    response_text: &str,
    feedback: &str,
    provider: AiProviderKind,
) -> Vec<Value> {
    match provider {
        AiProviderKind::Codex | AiProviderKind::CodexAppServer => vec![
            json!({ "role": "assistant", "content": response_text }),
            json!({ "role": "user", "content": feedback }),
        ],
        AiProviderKind::Anthropic => vec![
            json!({"role": "assistant", "content": [{"type": "text", "text": response_text}]}),
            json!({"role": "user", "content": feedback}),
        ],
        _ => vec![
            json!({"role": "assistant", "content": response_text}),
            json!({"role": "user", "content": feedback}),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::chat_types::{ChatMessage, ChatRole, ImageAttachment, ToolCallInfo};
    use std::path::PathBuf;
    use std::time::Instant;

    fn user_msg(content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::User,
            content: content.to_string(),
            model: None,
            timestamp: Instant::now(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    fn assistant_msg(content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: content.to_string(),
            model: Some("test".to_string()),
            timestamp: Instant::now(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    fn assistant_msg_with_tools(content: &str, tool_calls: Vec<ToolCallInfo>) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: content.to_string(),
            model: Some("test".to_string()),
            timestamp: Instant::now(),
            images: vec![],
            tool_calls,
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    fn image_msg(content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::User,
            content: content.to_string(),
            model: None,
            timestamp: Instant::now(),
            images: vec![ImageAttachment {
                path: PathBuf::from("/tmp/screenshot.png"),
                mime_type: "image/png".to_string(),
                data: b"image bytes".to_vec(),
            }],
            tool_calls: vec![],
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    fn tool_msg(tool_call_id: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: content.to_string(),
            model: None,
            timestamp: Instant::now(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some(tool_call_id.to_string()),
            provider_state: vec![],
        }
    }

    #[test]
    fn openai_json_basic_messages() {
        let msgs = vec![user_msg("hello"), assistant_msg("hi")];
        let json = chat_messages_to_openai_json(&msgs);
        assert_eq!(json.len(), 2);
        assert_eq!(json[0]["role"], "user");
        assert_eq!(json[0]["content"], "hello");
        assert_eq!(json[1]["role"], "assistant");
        assert_eq!(json[1]["content"], "hi");
    }

    #[test]
    fn openai_json_filters_error_and_thinking() {
        let msgs = vec![
            user_msg("hello"),
            ChatMessage {
                role: ChatRole::Thinking,
                content: "hmm".to_string(),
                model: None,
                timestamp: Instant::now(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
                provider_state: vec![],
            },
            ChatMessage {
                role: ChatRole::Error,
                content: "oops".to_string(),
                model: None,
                timestamp: Instant::now(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
                provider_state: vec![],
            },
            assistant_msg("hi"),
        ];
        let json = chat_messages_to_openai_json(&msgs);
        assert_eq!(json.len(), 2);
    }

    #[test]
    fn openai_json_serializes_image_content_blocks() {
        let json = chat_messages_to_openai_json(&[image_msg("inspect this")]);
        assert_eq!(json[0]["content"][0]["type"], "text");
        assert_eq!(json[0]["content"][0]["text"], "inspect this");
        assert_eq!(json[0]["content"][1]["type"], "image_url");
        assert!(json[0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn ollama_json_serializes_image_bytes() {
        let json = chat_messages_to_ollama_json(&[image_msg("inspect this")]);
        assert_eq!(json[0]["content"], "inspect this");
        assert_eq!(json[0]["images"].as_array().unwrap().len(), 1);
        assert!(!json[0]["images"][0].as_str().unwrap().is_empty());
    }

    #[test]
    fn openai_json_assistant_with_tool_calls() {
        let tc = ToolCallInfo {
            id: "call_1".to_string(),
            name: "read_file".to_string(),
            arguments: serde_json::json!({"start_line": 1}),
        };
        let msgs = vec![
            user_msg("check file"),
            assistant_msg_with_tools("Let me check.", vec![tc]),
        ];
        let json = chat_messages_to_openai_json(&msgs);
        assert_eq!(json[1]["role"], "assistant");
        assert!(json[1]["tool_calls"].is_array());
        assert_eq!(json[1]["tool_calls"][0]["id"], "call_1");
        assert_eq!(json[1]["tool_calls"][0]["function"]["name"], "read_file");
    }

    #[test]
    fn openai_json_tool_role_messages() {
        let msgs = vec![
            user_msg("check file"),
            assistant_msg_with_tools(
                "",
                vec![ToolCallInfo {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: serde_json::json!({}),
                }],
            ),
            tool_msg("call_1", "file contents here"),
        ];
        let json = chat_messages_to_openai_json(&msgs);
        assert_eq!(json[2]["role"], "tool");
        assert_eq!(json[2]["content"], "file contents here");
        assert_eq!(json[2]["tool_call_id"], "call_1");
    }

    #[test]
    fn anthropic_json_basic_messages() {
        let msgs = vec![user_msg("hello"), assistant_msg("hi")];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json.len(), 2);
        assert_eq!(json[0]["role"], "user");
        assert_eq!(json[0]["content"], "hello");
        assert_eq!(json[1]["role"], "assistant");
    }

    #[test]
    fn anthropic_json_serializes_image_content_blocks() {
        let json = chat_messages_to_anthropic_json(&[image_msg("inspect this")]);
        assert_eq!(json[0]["content"][0]["type"], "image");
        assert_eq!(json[0]["content"][0]["source"]["media_type"], "image/png");
        assert_eq!(json[0]["content"][1]["type"], "text");
        assert_eq!(json[0]["content"][1]["text"], "inspect this");
    }

    #[test]
    fn anthropic_json_tool_results_as_user() {
        let tc = ToolCallInfo {
            id: "toolu_1".to_string(),
            name: "read_file".to_string(),
            arguments: serde_json::json!({}),
        };
        let msgs = vec![
            user_msg("check"),
            assistant_msg_with_tools("", vec![tc]),
            tool_msg("toolu_1", "file content"),
        ];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json.len(), 3); // user, assistant, user (tool result)
                                   // Tool results become a user message with tool_result blocks
        assert_eq!(json[2]["role"], "user");
        let content = json[2]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[0]["tool_use_id"], "toolu_1");
        assert_eq!(content[0]["content"], "file content");
    }

    // -----------------------------------------------------------------------
    // apply_optional_params tests
    // -----------------------------------------------------------------------

    fn test_profile(provider: AiProviderKind) -> AiProfileConfig {
        use crate::ai::types::{
            AgentLoopConfig, ContextGatheringPolicy, EditFormat, ProfileScope, RetryPolicy,
        };
        AiProfileConfig {
            name: "test".to_string(),
            provider,
            model: "test-model".to_string(),
            base_url: None,
            api_key: None,
            api_key_env: None,
            system_prompt: None,
            temperature: Some(0.7),
            max_tokens: None,
            edit_format: EditFormat::default(),
            chat_edit_format: None,
            context: ContextGatheringPolicy::default(),
            agent_loop: AgentLoopConfig::default(),
            tools: vec![],
            scope: ProfileScope::default(),
            edit_prompt: None,
            chat_prompt: None,
            chat_edit_prompt: None,
            reasoning_effort: None,
            verbosity: None,
            syntax_check: None,
            retry: RetryPolicy::default(),
        }
    }

    #[test]
    fn claude_5_api_uses_output_config_and_skips_thinking_blocks() {
        let mut profile = test_profile(AiProviderKind::Anthropic);
        profile.model = "claude-sonnet-5-6".into();
        profile.reasoning_effort = Some("high".into());
        let mut body = json!({});
        apply_optional_params(&mut body, &profile, None);
        assert_eq!(body["output_config"]["effort"], "high");
        assert!(body.get("temperature").is_none());
        let response = json!({"content":[
            {"type":"thinking","thinking":"..."},
            {"type":"text","text":"first"},
            {"type":"text","text":" second"}
        ]});
        assert_eq!(parse_anthropic_content(&response).unwrap(), "first second");
    }

    #[test]
    fn reasoning_effort_openai() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.reasoning_effort = Some("low".to_string());
        let mut body = json!({ "model": "o3" });
        apply_optional_params(&mut body, &profile, None);
        assert_eq!(body["reasoning_effort"], "low");
        assert!(body.get("reasoning").is_none());
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn reasoning_effort_none_is_explicit() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.reasoning_effort = Some("none".to_string());
        let mut body = json!({ "model": "gpt-6-sol" });
        apply_optional_params(&mut body, &profile, None);
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("reasoning").is_none());
        // temperature should still be present
        assert!(body.get("temperature").is_some());
    }

    #[test]
    fn reasoning_effort_ignored_for_anthropic() {
        let mut profile = test_profile(AiProviderKind::Anthropic);
        profile.reasoning_effort = Some("high".to_string());
        let mut body = json!({ "model": "claude" });
        apply_optional_params(&mut body, &profile, None);
        assert!(body.get("reasoning").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn verbosity_openai() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.verbosity = Some("high".to_string());
        let mut body = json!({ "model": "gpt" });
        apply_optional_params(&mut body, &profile, None);
        assert_eq!(body["text"]["verbosity"], "high");
    }

    #[test]
    fn verbosity_ignored_for_ollama() {
        let mut profile = test_profile(AiProviderKind::Ollama);
        profile.verbosity = Some("high".to_string());
        let mut body = json!({ "model": "llama" });
        apply_optional_params(&mut body, &profile, None);
        assert!(body.get("text").is_none());
    }

    #[test]
    fn anthropic_json_assistant_with_tool_use() {
        let tc = ToolCallInfo {
            id: "toolu_1".to_string(),
            name: "read_file".to_string(),
            arguments: serde_json::json!({"start_line": 1}),
        };
        let msgs = vec![
            user_msg("check"),
            assistant_msg_with_tools("Let me check.", vec![tc]),
        ];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json[1]["role"], "assistant");
        let content = json[1]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2); // text + tool_use
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "Let me check.");
        assert_eq!(content[1]["type"], "tool_use");
        assert_eq!(content[1]["id"], "toolu_1");
        assert_eq!(content[1]["name"], "read_file");
    }

    fn error_msg(content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Error,
            content: content.to_string(),
            model: None,
            timestamp: Instant::now(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    fn tool_call(id: &str, name: &str) -> ToolCallInfo {
        ToolCallInfo {
            id: id.to_string(),
            name: name.to_string(),
            arguments: serde_json::json!({}),
        }
    }

    #[test]
    fn anthropic_json_repairs_tool_use_with_no_results() {
        // A cancelled turn commits tool_use blocks, then only an Error
        // message (which serialization filters out).
        let msgs = vec![
            user_msg("run it"),
            assistant_msg_with_tools("", vec![tool_call("toolu_1", "bash")]),
            error_msg("Generation stopped by user."),
            user_msg("continue"),
        ];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json.len(), 4); // user, assistant, synthetic tool_result, user
        assert_eq!(json[2]["role"], "user");
        let blocks = json[2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "toolu_1");
        assert_eq!(blocks[0]["content"], "cancelled before execution");
        assert_eq!(json[3]["content"], "continue");
    }

    #[test]
    fn anthropic_json_repairs_partially_answered_tool_uses() {
        let msgs = vec![
            assistant_msg_with_tools(
                "",
                vec![
                    tool_call("toolu_1", "bash"),
                    tool_call("toolu_2", "read_file"),
                ],
            ),
            tool_msg("toolu_1", "shell output"),
        ];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json.len(), 2);
        let blocks = json[1]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["tool_use_id"], "toolu_1");
        assert_eq!(blocks[0]["content"], "shell output");
        assert_eq!(blocks[1]["tool_use_id"], "toolu_2");
        assert_eq!(blocks[1]["content"], "cancelled before execution");
    }

    #[test]
    fn anthropic_json_does_not_touch_fully_answered_tool_uses() {
        let msgs = vec![
            assistant_msg_with_tools("", vec![tool_call("toolu_1", "bash")]),
            tool_msg("toolu_1", "shell output"),
        ];
        let json = chat_messages_to_anthropic_json(&msgs);
        assert_eq!(json.len(), 2);
        let blocks = json[1]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["content"], "shell output");
    }

    #[test]
    fn openai_json_repairs_dangling_tool_calls() {
        let msgs = vec![
            assistant_msg_with_tools(
                "",
                vec![
                    tool_call("call_1", "bash"),
                    tool_call("call_2", "read_file"),
                ],
            ),
            tool_msg("call_1", "shell output"),
            user_msg("continue"),
        ];
        let json = chat_messages_to_openai_json(&msgs);
        assert_eq!(json.len(), 4);
        assert_eq!(json[1]["role"], "tool");
        assert_eq!(json[1]["tool_call_id"], "call_1");
        assert_eq!(json[2]["role"], "tool");
        assert_eq!(json[2]["tool_call_id"], "call_2");
        assert_eq!(json[2]["content"], "cancelled before execution");
        assert_eq!(json[3]["role"], "user");
    }

    #[test]
    fn ollama_json_repairs_dangling_tool_calls() {
        let msgs = vec![
            assistant_msg_with_tools(
                "",
                vec![
                    tool_call("call_1", "bash"),
                    tool_call("call_2", "read_file"),
                ],
            ),
            tool_msg("call_1", "shell output"),
        ];
        let json = chat_messages_to_ollama_json(&msgs);
        assert_eq!(json.len(), 3);
        assert_eq!(json[1]["role"], "tool");
        assert_eq!(json[1]["tool_name"], "bash");
        assert_eq!(json[2]["role"], "tool");
        assert_eq!(json[2]["tool_name"], "read_file");
        assert_eq!(json[2]["content"], "cancelled before execution");
    }

    // -----------------------------------------------------------------------
    // read_api_key / API key registry tests
    // -----------------------------------------------------------------------

    #[test]
    fn api_key_registry_env_var() {
        let mut registry = HashMap::new();
        registry.insert(
            "test_key".to_string(),
            ApiKeyConfig {
                env_var: Some("OVIM_TEST_API_KEY_12345".to_string()),
                file: None,
            },
        );
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.api_key = Some("test_key".to_string());

        let result = read_api_key_with(&profile, &registry, &|name| {
            (name == "OVIM_TEST_API_KEY_12345")
                .then(|| "sk-secret".to_string())
                .ok_or_else(|| anyhow!("missing test environment variable `{name}`"))
        });

        assert_eq!(result.unwrap(), "sk-secret");
    }

    #[test]
    fn api_key_registry_missing_name() {
        let registry = HashMap::new(); // empty
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.api_key = Some("nonexistent".to_string());

        let result = read_api_key(&profile, &registry);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("nonexistent"),
            "error should mention the missing key name: {msg}"
        );
    }

    #[test]
    fn api_key_fallback_to_api_key_env() {
        let registry = HashMap::new();
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.api_key = None;
        profile.api_key_env = Some("OVIM_TEST_FALLBACK_KEY_67890".to_string());

        let result = read_api_key_with(&profile, &registry, &|name| {
            (name == "OVIM_TEST_FALLBACK_KEY_67890")
                .then(|| "sk-fallback".to_string())
                .ok_or_else(|| anyhow!("missing test environment variable `{name}`"))
        });

        assert_eq!(result.unwrap(), "sk-fallback");
    }

    #[test]
    fn api_key_registry_file() {
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("api_key.txt");
        std::fs::write(&key_file, "  sk-from-file  \n").unwrap();

        let mut registry = HashMap::new();
        registry.insert(
            "file_key".to_string(),
            ApiKeyConfig {
                env_var: None,
                file: Some(key_file.to_string_lossy().to_string()),
            },
        );
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.api_key = Some("file_key".to_string());

        let result = read_api_key(&profile, &registry);
        assert_eq!(result.unwrap(), "sk-from-file");
    }

    // -----------------------------------------------------------------------
    // resolve_edit_system_prompt tests
    // -----------------------------------------------------------------------

    fn test_request() -> AiRequest {
        use crate::ai::types::EditFormat;
        AiRequest {
            prompt: "fix this".to_string(),
            selected_text: "let x = 1;".to_string(),
            language_id: Some("rust".to_string()),
            file_path: Some("main.rs".to_string()),
            edit_format: EditFormat::Json,
            context_pack: None,
        }
    }

    #[test]
    fn resolve_edit_system_prompt_profile_override() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.edit_prompt = Some("You are a {{language}} expert.".to_string());
        let prompts = HashMap::new();
        let request = test_request();

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "You are a rust expert.");
    }

    #[test]
    fn resolve_edit_system_prompt_global_template() {
        let profile = test_profile(AiProviderKind::OpenAi);
        let mut prompts = HashMap::new();
        prompts.insert(
            "edit".to_string(),
            "Edit {{file}} ({{language}})".to_string(),
        );
        let request = test_request();

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Edit main.rs (rust)");
    }

    #[test]
    fn resolve_edit_system_prompt_hardcoded_fallback() {
        let profile = test_profile(AiProviderKind::OpenAi);
        let prompts = HashMap::new();
        let request = test_request();

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        // Should get the default JSON edit format prompt
        assert!(
            result.contains("JSON"),
            "expected JSON fallback, got: {result}"
        );
    }

    #[test]
    fn resolve_edit_system_prompt_profile_edit_prompt_wins_over_global() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.edit_prompt = Some("Profile override".to_string());
        let mut prompts = HashMap::new();
        prompts.insert("edit".to_string(), "Global template".to_string());
        let request = test_request();

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Profile override");
    }

    #[test]
    fn resolve_edit_system_prompt_raw_system_prompt_fallback() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.system_prompt = Some("Custom raw prompt".to_string());
        let prompts = HashMap::new();
        let request = test_request();

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Custom raw prompt");
    }

    #[test]
    fn resolve_edit_system_prompt_format_prompt() {
        let profile = test_profile(AiProviderKind::OpenAi);
        let prompts = HashMap::new();
        let mut format_prompts = HashMap::new();
        format_prompts.insert(
            "upper".to_string(),
            "Return code as-is for {{language}}.".to_string(),
        );
        let mut request = test_request();
        request.edit_format = crate::ai::types::EditFormat::Lua("upper".to_string());

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &format_prompts,
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Return code as-is for rust.");
    }

    #[test]
    fn resolve_edit_system_prompt_profile_wins_over_format() {
        let mut profile = test_profile(AiProviderKind::OpenAi);
        profile.edit_prompt = Some("Profile wins".to_string());
        let prompts = HashMap::new();
        let mut format_prompts = HashMap::new();
        format_prompts.insert("upper".to_string(), "Format prompt".to_string());
        let mut request = test_request();
        request.edit_format = crate::ai::types::EditFormat::Lua("upper".to_string());

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &format_prompts,
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Profile wins");
    }

    #[test]
    fn resolve_edit_system_prompt_format_specific_key() {
        let profile = test_profile(AiProviderKind::OpenAi);
        let mut prompts = HashMap::new();
        prompts.insert(
            "selection_codeblock".to_string(),
            "Codeblock prompt for {{language}}".to_string(),
        );
        // Also set a catch-all "edit" — should NOT be used
        prompts.insert("edit".to_string(), "Generic edit prompt".to_string());
        let mut request = test_request();
        request.edit_format = crate::ai::types::EditFormat::Codeblock;

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Codeblock prompt for rust");
    }

    #[test]
    fn resolve_edit_system_prompt_edit_key_still_works() {
        let profile = test_profile(AiProviderKind::OpenAi);
        let mut prompts = HashMap::new();
        // Only "edit" key, no format-specific key
        prompts.insert("edit".to_string(), "Catch-all for {{file}}".to_string());
        let mut request = test_request();
        request.edit_format = crate::ai::types::EditFormat::Codeblock;

        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &request.edit_format,
        );
        assert_eq!(result, "Catch-all for main.rs");
    }

    // -----------------------------------------------------------------------
    // Retry helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn format_instructions_for_all_variants() {
        use crate::ai::types::EditFormat;

        let json_hint = format_instructions_for(&EditFormat::Json);
        assert!(json_hint.contains("JSON"), "got: {json_hint}");

        let cb_hint = format_instructions_for(&EditFormat::Codeblock);
        assert!(cb_hint.contains("code block"), "got: {cb_hint}");

        let raw_hint = format_instructions_for(&EditFormat::Raw);
        assert!(!raw_hint.is_empty());

        // Other variants use the generic fallback.
        let lua_hint = format_instructions_for(&EditFormat::Lua("custom".to_string()));
        assert!(!lua_hint.is_empty());
    }

    #[test]
    fn build_retry_messages_openai_shape() {
        let msgs = build_retry_messages("bad output", "please fix", AiProviderKind::OpenAi);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "assistant");
        assert_eq!(msgs[0]["content"], "bad output");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "please fix");
    }

    #[test]
    fn build_retry_messages_anthropic_shape() {
        let msgs = build_retry_messages("bad output", "please fix", AiProviderKind::Anthropic);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "assistant");
        // Anthropic wraps assistant content in a content block array.
        let content = msgs[0]["content"].as_array().expect("should be array");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "bad output");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "please fix");
    }

    #[test]
    fn build_retry_messages_ollama_same_as_openai() {
        let msgs = build_retry_messages("out", "fix", AiProviderKind::Ollama);
        assert_eq!(msgs[0]["content"], "out");
        // Ollama uses plain string content, same as OpenAI.
        assert!(msgs[0]["content"].is_string());
    }

    #[test]
    fn resolve_edit_system_prompt_with_different_format() {
        // Verify the refactored function respects the explicit format parameter
        // even when it differs from request.edit_format.
        let profile = test_profile(AiProviderKind::OpenAi);
        let prompts = HashMap::new();
        let request = test_request(); // edit_format = Json

        // Pass Codeblock as the explicit format — should get codeblock fallback, not JSON.
        let result = resolve_edit_system_prompt(
            &profile,
            &prompts,
            &HashMap::new(),
            &request,
            &crate::ai::types::EditFormat::Codeblock,
        );
        assert!(
            !result.contains("JSON"),
            "should use codeblock format, not JSON. got: {result}"
        );
    }

    #[test]
    fn extraction_feedback_for_invalid_json() {
        use crate::ai::extract::extract_response;
        use crate::ai::types::EditFormat;

        let bad_response = "Sure! Here is the code:\nfn main() {}";
        let result = extract_response(&EditFormat::Json, bad_response);
        assert!(result.is_err(), "should fail to parse non-JSON response");

        // Verify we can construct a meaningful feedback message from the error.
        let err = result.unwrap_err();
        let feedback = format!(
            "Your response could not be parsed. Error: {}. Please respond with {}.",
            err,
            format_instructions_for(&EditFormat::Json),
        );
        assert!(feedback.contains("JSON"));
    }

    #[test]
    fn extraction_feedback_for_missing_codeblock() {
        use crate::ai::extract::extract_response;
        use crate::ai::types::EditFormat;

        let bad_response = "Here is the fix:\nfn main() { println!(\"hello\"); }";
        let result = extract_response(&EditFormat::Codeblock, bad_response);
        assert!(result.is_err(), "should fail without fenced code block");

        let err = result.unwrap_err();
        let feedback = format!(
            "Your response could not be parsed. Error: {}. Please respond with {}.",
            err,
            format_instructions_for(&EditFormat::Codeblock),
        );
        assert!(feedback.contains("code block"));
    }
}
