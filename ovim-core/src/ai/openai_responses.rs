//! Public OpenAI Responses API. Authentication is always an explicit API key.

use super::chat_types::{ChatMessage, ChatRole, StreamChunk};
use super::config::AiProfileConfig;
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use futures_core::Stream;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::pin::Pin;
use tokio::sync::mpsc::UnboundedSender;

pub(super) async fn request_text(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    key: &str,
    input: String,
    instructions: &str,
) -> Result<String> {
    let message = ChatMessage {
        role: ChatRole::User,
        content: input,
        model: None,
        timestamp: std::time::Instant::now(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        provider_state: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    stream(
        client,
        profile,
        key,
        &[message],
        Some(instructions),
        None,
        tx,
    )
    .await?;
    let mut output = String::new();
    while let Ok(chunk) = rx.try_recv() {
        match chunk {
            StreamChunk::Content(text) => output.push_str(&text),
            StreamChunk::Error(error) => return Err(anyhow!(error)),
            _ => {}
        }
    }
    if output.is_empty() {
        Err(anyhow!("OpenAI Responses returned no text"))
    } else {
        Ok(output)
    }
}

pub(super) async fn stream(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    key: &str,
    messages: &[ChatMessage],
    system_prompt: Option<&str>,
    tools: Option<&[Value]>,
    tx: UnboundedSender<StreamChunk>,
) -> Result<()> {
    let response = responses_request(client, profile, key, messages, system_prompt, tools)
        .send()
        .await
        .context("OpenAI Responses request failed")?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| text.chars().take(2000).collect());
        anyhow::bail!("OpenAI Responses returned {status}: {detail}");
    }
    parse_responses_stream(Box::pin(response.bytes_stream()), tx).await
}

fn responses_request(
    client: &reqwest::Client,
    profile: &AiProfileConfig,
    key: &str,
    messages: &[ChatMessage],
    system_prompt: Option<&str>,
    tools: Option<&[Value]>,
) -> reqwest::RequestBuilder {
    let base = profile
        .base_url
        .as_deref()
        .unwrap_or("https://api.openai.com/v1")
        .trim_end_matches('/');
    let instructions = system_prompt
        .or(profile.system_prompt.as_deref())
        .unwrap_or("You are the AI assistant embedded in Ovim. Use Ovim's tools for all actions.");
    let mut body = json!({
        "model": profile.model,
        "store": false,
        "stream": true,
        "instructions": instructions,
        "input": messages_to_responses_input(messages),
        "include": ["reasoning.encrypted_content"],
        "tool_choice": "auto",
        "parallel_tool_calls": true,
    });
    apply_profile_options(&mut body, profile);
    if let Some(tools) = tools {
        body["tools"] = Value::Array(tools.iter().map(flatten_tool_schema).collect());
    }
    client
        .post(format!("{base}/responses"))
        .bearer_auth(key)
        .json(&body)
}

fn apply_profile_options(body: &mut Value, profile: &AiProfileConfig) {
    if let Some(verbosity) = profile.verbosity.as_deref() {
        body["text"] = json!({ "verbosity": verbosity });
    }
    if let Some(effort) = profile.resolve_reasoning_effort(None) {
        body["reasoning"] = json!({ "effort": effort, "summary": "auto" });
    }

    if let Some(limit) = profile.max_tokens {
        body["max_output_tokens"] = json!(limit);
    }
}

fn flatten_tool_schema(tool: &Value) -> Value {
    let Some(function) = tool.get("function") else {
        return tool.clone();
    };
    json!({
        "type": "function",
        "strict": false,
        "name": function.get("name").cloned().unwrap_or(Value::Null),
        "description": function.get("description").cloned().unwrap_or(Value::Null),
        "parameters": function.get("parameters").cloned().unwrap_or_else(|| json!({"type":"object"})),
    })
}

fn split_tool_id(id: &str) -> (&str, Option<&str>) {
    id.split_once('|')
        .map_or((id, None), |(call, item)| (call, Some(item)))
}

fn messages_to_responses_input(messages: &[ChatMessage]) -> Vec<Value> {
    let mut input = Vec::new();
    for message in messages {
        match message.role {
            ChatRole::User => {
                let mut content = Vec::new();
                if !message.content.is_empty() {
                    content.push(json!({"type":"input_text", "text":message.content}));
                }
                for image in &message.images {
                    content.push(json!({
                        "type":"input_image",
                        "image_url":image.data_url(),
                    }));
                }
                input.push(json!({"role":"user", "content":content}));
            }
            ChatRole::Assistant => {
                input.extend(message.provider_state.iter().cloned());
                if !message.content.is_empty() {
                    input.push(json!({
                        "role":"assistant",
                        "content":message.content,
                    }));
                }
                for call in &message.tool_calls {
                    let (call_id, item_id) = split_tool_id(&call.id);
                    let mut item = json!({
                        "type":"function_call",
                        "call_id":call_id,
                        "name":call.name,
                        "arguments":call.arguments.to_string(),
                        "status":"completed",
                    });
                    if let Some(id) = item_id {
                        item["id"] = json!(id);
                    }
                    input.push(item);
                }
            }
            ChatRole::Tool => {
                let (call_id, _) = split_tool_id(message.tool_call_id.as_deref().unwrap_or(""));
                let output = if message.images.is_empty() {
                    Value::String(message.content.clone())
                } else {
                    let mut output = vec![json!({"type":"input_text", "text":message.content})];
                    output.extend(message.images.iter().map(|image| {
                        json!({
                            "type":"input_image",
                            "image_url":image.data_url(),
                        })
                    }));
                    Value::Array(output)
                };
                input.push(json!({
                    "type":"function_call_output",
                    "call_id":call_id,
                    "output":output,
                }));
            }
            ChatRole::Thinking | ChatRole::Error => {}
        }
    }
    repair_dangling_function_calls(&mut input);
    input
}

/// Inject a synthetic `function_call_output` for every `function_call` item
/// that has no matching output. Cancelled or interrupted turns can commit the
/// assistant tool calls without results, and the Responses API rejects such
/// requests. Mirrors the per-provider repairs in `provider.rs`.
fn repair_dangling_function_calls(input: &mut Vec<Value>) {
    let mut i = 0;
    while i < input.len() {
        if input[i]["type"] != "function_call" {
            i += 1;
            continue;
        }
        let mut ids = Vec::new();
        let mut j = i;
        while j < input.len() && input[j]["type"] == "function_call" {
            if let Some(id) = input[j]["call_id"].as_str() {
                ids.push(id.to_string());
            }
            j += 1;
        }
        let mut present = std::collections::HashSet::new();
        while j < input.len() && input[j]["type"] == "function_call_output" {
            if let Some(id) = input[j]["call_id"].as_str() {
                present.insert(id.to_string());
            }
            j += 1;
        }
        for id in ids {
            if present.contains(&id) {
                continue;
            }
            input.insert(
                j,
                json!({
                    "type": "function_call_output",
                    "call_id": id,
                    "output": "cancelled before execution",
                }),
            );
            j += 1;
        }
        i = j;
    }
}

#[derive(Default)]
struct FunctionCallAccumulator {
    id: String,
    call_id: String,
    name: String,
    arguments: String,
}

async fn parse_responses_stream<E: std::fmt::Display>(
    mut stream: Pin<Box<dyn Stream<Item = std::result::Result<Bytes, E>> + Send>>,
    tx: UnboundedSender<StreamChunk>,
) -> Result<()> {
    use std::future::poll_fn;
    let mut pending = Vec::<u8>::new();
    let mut calls: BTreeMap<u64, FunctionCallAccumulator> = BTreeMap::new();
    let mut provider_state = Vec::new();
    let mut terminal = false;

    while let Some(item) = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let bytes = item.map_err(|error| anyhow!("OpenAI Responses stream failed: {error}"))?;
        pending.extend_from_slice(&bytes);
        while let Some(pos) = pending.iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&pending[..pos])
                .trim_end_matches('\r')
                .to_string();
            pending.drain(..=pos);
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let event: Value = serde_json::from_str(data).with_context(|| {
                format!(
                    "invalid OpenAI Responses event: {}",
                    data.chars().take(200).collect::<String>()
                )
            })?;
            let kind = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match kind {
                "response.output_text.delta" => {
                    if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                        let _ = tx.send(StreamChunk::Content(delta.to_owned()));
                    }
                }
                "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                    if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                        let _ = tx.send(StreamChunk::Thinking(delta.to_owned()));
                    }
                }
                "response.output_item.added" | "response.output_item.done" => {
                    let index = event
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if let Some(item) = event.get("item") {
                        match item.get("type").and_then(Value::as_str).unwrap_or_default() {
                            "function_call" => {
                                let call = calls.entry(index).or_default();
                                if let Some(value) = item.get("id").and_then(Value::as_str) {
                                    call.id = value.to_owned();
                                }
                                if let Some(value) = item.get("call_id").and_then(Value::as_str) {
                                    call.call_id = value.to_owned();
                                }
                                if let Some(value) = item.get("name").and_then(Value::as_str) {
                                    call.name = value.to_owned();
                                }
                                if kind.ends_with(".done") {
                                    if let Some(value) =
                                        item.get("arguments").and_then(Value::as_str)
                                    {
                                        call.arguments = value.to_owned();
                                    }
                                }
                            }
                            "reasoning" if kind.ends_with(".done") => {
                                provider_state.push(item.clone())
                            }
                            _ => {}
                        }
                    }
                }
                "response.function_call_arguments.delta" => {
                    let index = event
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                        calls.entry(index).or_default().arguments.push_str(delta);
                    }
                }
                "response.function_call_arguments.done" => {
                    let index = event
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let call = calls.entry(index).or_default();
                    if let Some(arguments) = event.get("arguments").and_then(Value::as_str) {
                        call.arguments = arguments.to_owned();
                    }
                }
                "response.completed" | "response.done" => {
                    if let Some(output) =
                        event.pointer("/response/output").and_then(Value::as_array)
                    {
                        for item in output {
                            if item.get("type").and_then(Value::as_str) == Some("reasoning")
                                && !provider_state
                                    .iter()
                                    .any(|existing| existing.get("id") == item.get("id"))
                            {
                                provider_state.push(item.clone());
                            }
                        }
                    }
                    // A completed item can still belong to an incomplete response.
                    // Validate the entire batch in output order before handing it off.
                    let batch = calls
                        .values()
                        .map(complete_call)
                        .collect::<Result<Vec<_>>>()?;
                    for chunk in batch {
                        let _ = tx.send(chunk);
                    }
                    if !provider_state.is_empty() {
                        let _ = tx.send(StreamChunk::ProviderState(provider_state.clone()));
                    }
                    let _ = tx.send(StreamChunk::Done);
                    terminal = true;
                    break;
                }
                "response.incomplete" => {
                    let reason = event
                        .pointer("/response/incomplete_details/reason")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown reason");
                    anyhow::bail!("OpenAI response incomplete: {reason}");
                }
                "response.failed" | "error" => {
                    let message = event
                        .pointer("/response/error/message")
                        .or_else(|| event.pointer("/error/message"))
                        .or_else(|| event.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("OpenAI Responses failed");
                    return Err(anyhow!(message.to_owned()));
                }
                _ => {}
            }
        }
        if terminal {
            break;
        }
    }
    if terminal {
        Ok(())
    } else {
        Err(anyhow!("OpenAI Responses stream ended before completion"))
    }
}

fn complete_call(call: &FunctionCallAccumulator) -> Result<StreamChunk> {
    if call.name.is_empty() || call.call_id.is_empty() {
        anyhow::bail!("OpenAI returned a tool call without a name or call ID");
    }
    // No argument payload at all is a legitimate zero-argument call, but a
    // payload that fails to parse (e.g. truncated before `.done` arrived)
    // must never silently execute the tool with `{}`.
    let arguments = if call.arguments.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&call.arguments).map_err(|error| {
            anyhow!(
                "OpenAI sent malformed arguments for tool '{}': {error}",
                call.name
            )
        })?
    };
    let id = if call.id.is_empty() {
        call.call_id.clone()
    } else {
        format!("{}|{}", call.call_id, call.id)
    };
    Ok(StreamChunk::ToolCallComplete {
        id,
        name: call.name.clone(),
        arguments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::task::{Context, Poll};
    use std::time::Instant;

    struct TestStream(VecDeque<std::io::Result<Bytes>>);

    impl Stream for TestStream {
        type Item = std::io::Result<Bytes>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Ready(self.0.pop_front())
        }
    }

    fn message(role: ChatRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
            model: None,
            timestamp: Instant::now(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            provider_state: vec![],
        }
    }

    #[test]
    fn direct_input_replays_tool_calls_and_results() {
        let mut assistant = message(ChatRole::Assistant, "checking");
        assistant
            .provider_state
            .push(json!({"type":"reasoning","id":"r1","encrypted_content":"opaque"}));
        assistant
            .tool_calls
            .push(super::super::chat_types::ToolCallInfo {
                id: "call_1|fc_1".into(),
                name: "read_file".into(),
                arguments: json!({"path":"src/main.rs"}),
            });
        let mut tool = message(ChatRole::Tool, "contents");
        tool.tool_call_id = Some("call_1|fc_1".into());
        let input =
            messages_to_responses_input(&[message(ChatRole::User, "inspect"), assistant, tool]);
        assert!(input
            .iter()
            .any(|item| item.get("type") == Some(&json!("reasoning"))));
        assert!(input
            .iter()
            .any(|item| item.get("call_id") == Some(&json!("call_1"))
                && item.get("type") == Some(&json!("function_call"))));
        assert!(input
            .iter()
            .any(|item| item.get("call_id") == Some(&json!("call_1"))
                && item.get("type") == Some(&json!("function_call_output"))));
    }

    #[test]
    fn direct_input_repairs_dangling_function_calls() {
        // A cancelled batch commits the assistant tool calls without results;
        // the serializer must synthesize outputs or the Responses API rejects
        // the next request.
        let mut assistant = message(ChatRole::Assistant, "");
        assistant
            .tool_calls
            .push(super::super::chat_types::ToolCallInfo {
                id: "call_1|fc_1".into(),
                name: "bash".into(),
                arguments: json!({"command":"true"}),
            });
        assistant
            .tool_calls
            .push(super::super::chat_types::ToolCallInfo {
                id: "call_2|fc_2".into(),
                name: "read_file".into(),
                arguments: json!({"path":"src/main.rs"}),
            });
        let mut tool = message(ChatRole::Tool, "done");
        tool.tool_call_id = Some("call_1|fc_1".into());

        let input = messages_to_responses_input(&[
            message(ChatRole::User, "run it"),
            assistant,
            tool,
            message(ChatRole::User, "why did you stop?"),
        ]);

        let outputs: Vec<(&str, &Value)> = input
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| (item["call_id"].as_str().unwrap(), &item["output"]))
            .collect();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], ("call_1", &json!("done")));
        assert_eq!(outputs[1], ("call_2", &json!("cancelled before execution")));
        // The synthetic output must precede the next user message.
        let synthetic_index = input
            .iter()
            .position(|item| item["type"] == "function_call_output" && item["call_id"] == "call_2")
            .unwrap();
        let last_user_index = input
            .iter()
            .rposition(|item| item["role"] == "user")
            .unwrap();
        assert!(synthetic_index < last_user_index);
    }

    #[test]
    fn direct_input_sends_tool_image_results_as_vision_content() {
        let mut tool = message(
            ChatRole::Tool,
            "Image attached for visual inspection: mockup.png",
        );
        tool.tool_call_id = Some("call_image|fc_image".into());
        tool.images.push(super::super::chat_types::ImageAttachment {
            path: "mockup.png".into(),
            mime_type: "image/png".into(),
            data: b"image bytes".to_vec(),
        });

        let input = messages_to_responses_input(&[tool]);

        assert_eq!(input[0]["type"], "function_call_output");
        assert_eq!(input[0]["call_id"], "call_image");
        assert_eq!(input[0]["output"][0]["type"], "input_text");
        assert_eq!(input[0]["output"][1]["type"], "input_image");
        assert!(input[0]["output"][1]["image_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn tool_schema_is_responses_shape() {
        let value = flatten_tool_schema(
            &json!({"type":"function","function":{"name":"read_file","description":"Read","parameters":{"type":"object"}}}),
        );
        assert_eq!(value["name"], "read_file");
        assert!(value.get("function").is_none());
    }

    #[test]
    fn api_profile_builds_a_public_responses_request_with_separate_auth() {
        let config = super::super::config::AiConfig::default();
        let mut profile = config.profiles[super::super::types::PROFILE_LOCAL].clone();
        profile.provider = crate::ai::AiProviderKind::OpenAi;
        profile.model = "gpt-6.3-astra".into();
        profile.base_url = None;
        profile.reasoning_effort = Some("high".into());
        assert!(profile.uses_openai_responses());
        let request = responses_request(
            &reqwest::Client::new(),
            &profile,
            "test-key",
            &[message(ChatRole::User, "hello")],
            None,
            None,
        )
        .build()
        .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(request.headers()["authorization"], "Bearer test-key");
        assert!(!request.headers().contains_key("chatgpt-account-id"));
        let body: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["store"], false);
        assert!(body.get("temperature").is_none());
        profile.provider = crate::ai::AiProviderKind::Codex;
        assert!(!profile.uses_openai_responses());
        profile.provider = crate::ai::AiProviderKind::OpenAi;
        profile.model = "gpt-4o".into();
        assert!(!profile.uses_openai_responses());
    }

    #[tokio::test]
    async fn incomplete_responses_do_not_signal_success() {
        let events = concat!(
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"delete_lines\",\"arguments\":\"{}\"}}\n\n",
            "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"
        );
        let stream = TestStream(VecDeque::from([Ok(Bytes::from_static(events.as_bytes()))]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let error = parse_responses_stream(Box::pin(stream), tx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("max_output_tokens"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn responses_request_uses_output_token_limit() {
        let config = super::super::config::AiConfig::default();
        let profile = config
            .profiles
            .get(super::super::types::PROFILE_LOCAL)
            .expect("default profile has a max token limit");
        assert!(profile.max_tokens.is_some());
        let mut body = json!({});

        apply_profile_options(&mut body, profile);

        assert_eq!(body["max_output_tokens"], json!(profile.max_tokens));
        assert!(body.get("max_tokens").is_none());
    }

    #[tokio::test]
    async fn responses_stream_emits_tool_call_state_and_done() {
        let events = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read_file\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"README.md\\\"}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"reasoning\",\"id\":\"r_1\",\"encrypted_content\":\"opaque\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n"
        );
        let midpoint = events.len() / 2;
        let stream = TestStream(VecDeque::from([
            Ok(Bytes::copy_from_slice(&events.as_bytes()[..midpoint])),
            Ok(Bytes::copy_from_slice(&events.as_bytes()[midpoint..])),
        ]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        parse_responses_stream(Box::pin(stream), tx).await.unwrap();
        let chunks: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(chunks.iter().any(|chunk| matches!(
            chunk,
            StreamChunk::ToolCallComplete { id, name, arguments }
                if id == "call_1|fc_1" && name == "read_file" && arguments["path"] == "README.md"
        )));
        assert!(chunks.iter().any(|chunk| matches!(
            chunk,
            StreamChunk::ProviderState(items) if items[0]["id"] == "r_1"
        )));
        assert!(chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Done)));
    }

    #[tokio::test]
    async fn responses_stream_rejects_truncated_tool_arguments() {
        // `response.completed` arrives while the tool arguments are still
        // partial JSON — the call must surface a protocol error, never
        // execute with empty arguments.
        let events = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"delete_lines\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"from\\\": 4\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n"
        );
        let stream = TestStream(VecDeque::from([Ok(Bytes::from_static(events.as_bytes()))]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let error = parse_responses_stream(Box::pin(stream), tx)
            .await
            .expect_err("truncated tool arguments must fail the stream");
        assert!(error.to_string().contains("delete_lines"), "{error}");
        let chunks: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::ToolCallComplete { .. })));
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Done)));
    }

    #[tokio::test]
    async fn responses_stream_emits_leftover_calls_in_output_index_order() {
        // Three calls that never receive `output_item.done`, registered out
        // of order — the completion sweep must emit them by output_index.
        let events = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":3,\"item\":{\"type\":\"function_call\",\"id\":\"fc_3\",\"call_id\":\"call_3\",\"name\":\"tool_3\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_0\",\"call_id\":\"call_0\",\"name\":\"tool_0\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"id\":\"fc_2\",\"call_id\":\"call_2\",\"name\":\"tool_2\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":3,\"delta\":\"{}\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{}\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":2,\"delta\":\"{}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n"
        );
        let stream = TestStream(VecDeque::from([Ok(Bytes::from_static(events.as_bytes()))]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        parse_responses_stream(Box::pin(stream), tx).await.unwrap();
        let names: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|chunk| match chunk {
                StreamChunk::ToolCallComplete { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["tool_0", "tool_2", "tool_3"]);
    }

    #[tokio::test]
    async fn responses_stream_treats_missing_arguments_as_empty_object() {
        // A call with no argument payload at all is a legitimate
        // zero-argument invocation, not a protocol error.
        let events = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read_diagnostics\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n"
        );
        let stream = TestStream(VecDeque::from([Ok(Bytes::from_static(events.as_bytes()))]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        parse_responses_stream(Box::pin(stream), tx).await.unwrap();
        let chunks: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(chunks.iter().any(|chunk| matches!(
            chunk,
            StreamChunk::ToolCallComplete { name, arguments, .. }
                if name == "read_diagnostics" && arguments == &serde_json::json!({})
        )));
        assert!(chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Done)));
    }
}
