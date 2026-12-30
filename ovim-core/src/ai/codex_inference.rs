//! Adapt Ovim chat history and editor context to the local Codex harness.

use super::chat_types::{ChatMessage, ChatRole, StreamChunk};
use super::codex_app_server::DurableCodexSession;
use super::config::AiProfileConfig;
use anyhow::Result;
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub(crate) struct CodexInferenceRequest<'a> {
    pub profile: &'a AiProfileConfig,
    pub messages: &'a [ChatMessage],
    pub system_prompt: Option<&'a str>,
    pub working_file_path: Option<&'a str>,
    pub session_key: Option<&'a str>,
    pub turn_context: Option<&'a str>,
    pub tools: Option<&'a [Value]>,
    pub tx: UnboundedSender<StreamChunk>,
    pub durable_session: Option<DurableCodexSession>,
    pub steer_rx: Option<UnboundedReceiver<super::chat_types::ProviderSteerUpdate>>,
}

pub(crate) async fn stream(request: CodexInferenceRequest<'_>) -> Result<()> {
    let local_images: Vec<PathBuf> = request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == ChatRole::User)
        .map(|message| {
            message
                .images
                .iter()
                .map(|image| image.path.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut initial_input = render_app_server_input(request.messages);
    let mut continuation_input = request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == ChatRole::User)
        .map(|message| message.content.clone())
        .unwrap_or_default();
    if let Some(context) = request.turn_context.filter(|context| !context.is_empty()) {
        initial_input = format!("Current ovim editor context:\n{context}\n\n{initial_input}");
        continuation_input = format!(
            "Current ovim editor context:\n{context}\n\nUser request:\n{continuation_input}"
        );
    }
    let instructions = request
        .system_prompt
        .or(request.profile.system_prompt.as_deref())
        .unwrap_or("You are the AI assistant embedded in ovim.");
    super::codex_app_server::request(
        request.profile,
        &initial_input,
        Some(&continuation_input),
        instructions,
        request.working_file_path,
        &local_images,
        request.tools,
        Some(request.tx.clone()),
        request.session_key,
        request.durable_session,
        request.steer_rx,
    )
    .await?;
    let _ = request.tx.send(StreamChunk::Done);
    Ok(())
}

fn render_app_server_input(messages: &[ChatMessage]) -> String {
    let mut out = String::from(
        "The following is the current ovim conversation. Respond to the final user message.\n\n",
    );
    for message in messages {
        let label = match message.role {
            ChatRole::User => "USER",
            ChatRole::Assistant => "ASSISTANT",
            ChatRole::Tool => "TOOL RESULT",
            ChatRole::Thinking | ChatRole::Error => continue,
        };
        out.push_str(label);
        out.push_str(":\n");
        out.push_str(&message.content);
        out.push_str("\n\n");
    }
    out
}
