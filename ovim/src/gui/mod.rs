//! Native GUI bridge.
//!
//! The editor remains the source of truth. A dedicated runtime thread owns it
//! and exposes compact, serializable view models to desktop frontends. This is
//! intentionally not an HTML text editor pretending to be Vim: keyboard,
//! paste, picker, tab, and file-tree actions all flow back through Ovim's real
//! input/state machinery.

#[cfg(feature = "gui")]
pub mod app;
#[cfg(feature = "gui")]
pub mod browser;
mod diff;
#[cfg(all(feature = "gui", target_os = "macos"))]
mod mac_arrow_keys;
#[cfg(all(feature = "gui", target_os = "macos"))]
mod mac_text_input;
#[cfg(feature = "gui")]
mod menu;
mod panels;
mod picker_preview;
mod projection;
#[cfg(feature = "gui")]
mod terminal;
#[cfg(test)]
mod tests;
mod types;

pub use projection::snapshot;
pub use types::*;

use self::projection::{snapshot_with_cache, syntax_name, GuiProjectionCache};
use crate::cli::FileArg;
use crate::editor::{Editor, EditorServices, InputHandler};
use crate::frontend::{
    compute_text_width, handle_viewport_resize, refresh_after_input, TerminalRequest, TickState,
};
use crate::mode::Mode;
use crate::unicode::GraphemeCol;
use anyhow::{Context, Result};
use std::path::Path;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

const TICK_RATE: Duration = Duration::from_millis(50);

fn attach_chat_images(editor: &mut Editor, paths: &[std::path::PathBuf]) -> Result<()> {
    if editor.mode() != Mode::AiChat {
        anyhow::bail!("Open AI chat before dropping an image");
    }

    if paths.is_empty() {
        return Ok(());
    }
    let validated = paths
        .iter()
        .map(|path| {
            let supported = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "gif" | "webp"
                    )
                });
            if !supported {
                anyhow::bail!("Unsupported image format: {}", path.display());
            }
            path.to_str()
                .with_context(|| format!("Image path is not valid UTF-8: {}", path.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    for path in validated {
        editor.handle_paste_event(path)?;
    }
    Ok(())
}

/// Upper bound on one `gui_scroll` request, so a runaway wheel delta cannot stall the editor.
const MAX_GUI_SCROLL_LINES: i32 = 10_000;

/// The grapheme column of `line` under display column `display_column`
/// (tabs and wide characters expanded); `line` clamps to the buffer.
fn pointer_grapheme_column(editor: &Editor, line: usize, display_column: usize) -> usize {
    let line = line.min(editor.buffer().line_count().saturating_sub(1));
    let text = editor
        .buffer()
        .line_text(line)
        .map(|line| line.trim_end_matches(['\r', '\n']).to_string())
        .unwrap_or_default();
    let char_column = crate::display::display_col_to_char_col(
        &text,
        display_column,
        editor.indent_options().tab_width,
    );
    crate::unicode::char_to_grapheme_col(&text, crate::unicode::CharCol(char_column)).0
}

/// Gets out of the modes a click dismisses, the way Esc would. Insert mode is
/// kept (the click only moves the cursor there); other modes without a text
/// cursor fall back to a plain switch to Normal.
fn leave_modal_mode_for_click(editor: &mut Editor) {
    use ovim_core::key::{KeyCode, KeyEvent, Modifiers};

    // Esc from a visual search prompt returns to Visual, so it may take two.
    for _ in 0..3 {
        if !matches!(
            editor.mode(),
            Mode::Visual
                | Mode::VisualLine
                | Mode::VisualBlock
                | Mode::Command
                | Mode::Search
                | Mode::Replace
        ) {
            break;
        }
        let esc = KeyEvent::new(KeyCode::Esc, Modifiers::NONE);
        if InputHandler::handle_key_event_no_dirty(editor, esc).is_err() {
            break;
        }
    }
    if !matches!(editor.mode(), Mode::Normal | Mode::Insert) {
        editor.set_mode(Mode::Normal);
    }
}

enum GuiRequest {
    CodeLens {
        pane: usize,
        file_path: String,
        version: usize,
        index: usize,
        generation: u64,
        mode: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Snapshot {
        columns: u16,
        rows: u16,
        reply: oneshot::Sender<Result<GuiSnapshot, String>>,
    },
    VectorSource {
        reply: oneshot::Sender<Result<GuiVectorSource, String>>,
    },
    VectorFeedback {
        feedback: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    WorkspaceDirectory {
        reply: oneshot::Sender<Result<std::path::PathBuf, String>>,
    },
    DiffComment {
        pane: usize,
        buffer_id: u64,
        comment: diff::GuiDiffCommentInput,
        reply: oneshot::Sender<Result<(), String>>,
    },
    DiffAction {
        pane: usize,
        buffer_id: u64,
        action: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    OpenDiffSource {
        pane: usize,
        buffer_id: u64,
        path: String,
        line: usize,
        side: String,
        definition_column: Option<u32>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Key {
        input: GuiKeyInput,
        reply: oneshot::Sender<Result<(), String>>,
    },
    OpenAiChat {
        reply: oneshot::Sender<Result<(), String>>,
    },
    UpdateChatInput {
        expected_input: String,
        expected_cursor: usize,
        input: String,
        cursor: usize,
        action: Option<GuiKeyInput>,
        reply: oneshot::Sender<Result<GuiChatInputState, String>>,
    },
    SetChatInputCursor {
        offset: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetChatInputWidth {
        columns: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    RemoveChatImage {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectAiProfile {
        profile: String,
        model: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectReasoningEffort {
        effort: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectPermissionMode {
        mode: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ReplayChatTool {
        tool_call_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectChatMessage {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ManageQueuedChatInput {
        id: u64,
        action: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    AiPolicy {
        action: String,
        target: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    EditorCommand {
        command: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectChatAgent {
        agent_id: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Paste {
        text: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    AttachImages {
        paths: Vec<std::path::PathBuf>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    AttachImageData {
        name: String,
        data: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    PositionWalkthrough {
        current: usize,
        rows: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetCursor {
        pane: usize,
        line: usize,
        display_column: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Primary-button pointer gesture on the buffer text: press, drag, release.
    Mouse {
        pane: usize,
        line: usize,
        display_column: usize,
        kind: GuiMouseKind,
        click_count: u8,
        shift: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectTab {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Scrolls one pane's viewport (positive `lines` = down) without keys or focus changes.
    Scroll {
        pane: usize,
        lines: i32,
        reply: oneshot::Sender<Result<(), String>>,
    },
    FocusPane {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectPicker {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectCompletion {
        index: usize,
        activate: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectFileTree {
        index: usize,
        activate: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectProblem {
        kind: String,
        index: usize,
        activate: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectLsp {
        index: usize,
        activate: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// A click in the replace-in-files panel: select row `index` and `toggle`
    /// its checkbox, or `apply` the review.
    SearchReplaceRow {
        index: usize,
        action: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    DebugPanelRow {
        index: usize,
        action: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ToggleBreakpoint {
        line: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// A click on a fold marker in the gutter (`line` is 1-based).
    ToggleFold {
        line: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SelectDebugFrame {
        index: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Shutdown,
}

/// Send-side handle stored as Tauri application state.
#[derive(Clone)]
pub struct GuiBridge {
    requests: mpsc::UnboundedSender<GuiRequest>,
    updates: watch::Sender<Option<GuiSnapshot>>,
    terminal_requests: watch::Sender<Option<GuiTerminalRequest>>,
}

impl GuiBridge {
    pub fn spawn(file: Option<FileArg>, resume: bool, services: EditorServices) -> Result<Self> {
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (update_tx, _) = watch::channel(None);
        let (terminal_tx, _) = watch::channel(None);
        let terminal_requests = terminal_tx.clone();
        let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
        let editor_updates = update_tx.clone();

        std::thread::Builder::new()
            .name("ovim-gui-editor".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                let Ok(runtime) = runtime else {
                    let _ = ready_tx.send(Err("Failed to create GUI runtime".to_string()));
                    return;
                };
                runtime.block_on(run_editor(
                    file,
                    resume,
                    services,
                    request_rx,
                    editor_updates,
                    terminal_tx,
                    ready_tx,
                ));
            })
            .context("Failed to start the GUI editor thread")?;

        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(())) => Ok(Self {
                requests: request_tx,
                updates: update_tx,
                terminal_requests,
            }),
            Ok(Err(error)) => anyhow::bail!(error),
            Err(error) => anyhow::bail!("GUI editor initialization timed out: {error}"),
        }
    }

    /// Subscribe to coalesced editor-state changes.
    ///
    /// Tauri turns this watch stream into an IPC channel. Slow webviews only
    /// retain the newest snapshot instead of building an unbounded queue.
    pub fn subscribe(&self) -> watch::Receiver<Option<GuiSnapshot>> {
        self.updates.subscribe()
    }

    pub fn subscribe_terminal_requests(&self) -> watch::Receiver<Option<GuiTerminalRequest>> {
        self.terminal_requests.subscribe()
    }

    pub async fn snapshot(&self, columns: u16, rows: u16) -> Result<GuiSnapshot, String> {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(GuiRequest::Snapshot {
                columns,
                rows,
                reply,
            })
            .map_err(|_| "The Ovim editor thread has stopped".to_string())?;
        response
            .await
            .map_err(|_| "The Ovim editor thread closed the response".to_string())?
    }

    pub async fn vector_source(&self) -> Result<GuiVectorSource, String> {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(GuiRequest::VectorSource { reply })
            .map_err(|_| "The Ovim editor thread has stopped".to_string())?;
        response
            .await
            .map_err(|_| "The Ovim editor thread closed the response".to_string())?
    }

    pub async fn vector_feedback(&self, feedback: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::VectorFeedback { feedback, reply })
            .await
    }

    pub async fn workspace_directory(&self) -> Result<std::path::PathBuf, String> {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(GuiRequest::WorkspaceDirectory { reply })
            .map_err(|_| "The Ovim editor thread has stopped".to_string())?;
        response
            .await
            .map_err(|_| "The Ovim editor thread closed the response".to_string())?
    }

    pub async fn diff_comment(
        &self,
        pane: usize,
        buffer_id: u64,
        comment: diff::GuiDiffCommentInput,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::DiffComment {
            pane,
            buffer_id,
            comment,
            reply,
        })
        .await
    }

    pub async fn diff_action(
        &self,
        pane: usize,
        buffer_id: u64,
        action: String,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::DiffAction {
            pane,
            buffer_id,
            action,
            reply,
        })
        .await
    }

    pub async fn open_diff_source(
        &self,
        pane: usize,
        buffer_id: u64,
        path: String,
        line: usize,
        side: String,
        definition_column: Option<u32>,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::OpenDiffSource {
            pane,
            buffer_id,
            path,
            line,
            side,
            definition_column,
            reply,
        })
        .await
    }

    pub async fn key(&self, input: GuiKeyInput) -> Result<(), String> {
        self.request(|reply| GuiRequest::Key { input, reply }).await
    }

    pub async fn open_ai_chat(&self) -> Result<(), String> {
        self.request(|reply| GuiRequest::OpenAiChat { reply }).await
    }

    pub async fn paste(&self, text: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::Paste { text, reply })
            .await
    }

    pub async fn set_chat_input_cursor(&self, offset: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SetChatInputCursor { offset, reply })
            .await
    }

    pub async fn update_chat_input(
        &self,
        expected_input: String,
        expected_cursor: usize,
        input: String,
        cursor: usize,
        action: Option<GuiKeyInput>,
    ) -> Result<GuiChatInputState, String> {
        self.request(|reply| GuiRequest::UpdateChatInput {
            expected_input,
            expected_cursor,
            input,
            cursor,
            action,
            reply,
        })
        .await
    }

    pub async fn set_chat_input_width(&self, columns: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SetChatInputWidth { columns, reply })
            .await
    }

    pub async fn remove_chat_image(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::RemoveChatImage { index, reply })
            .await
    }

    pub async fn attach_images(&self, paths: Vec<std::path::PathBuf>) -> Result<(), String> {
        self.request(|reply| GuiRequest::AttachImages { paths, reply })
            .await
    }

    pub async fn attach_image_data(&self, name: String, data: Vec<u8>) -> Result<(), String> {
        self.request(|reply| GuiRequest::AttachImageData { name, data, reply })
            .await
    }

    pub async fn position_walkthrough(&self, current: usize, rows: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::PositionWalkthrough {
            current,
            rows,
            reply,
        })
        .await
    }

    pub async fn set_cursor(
        &self,
        pane: usize,
        line: usize,
        display_column: usize,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::SetCursor {
            pane,
            line,
            display_column,
            reply,
        })
        .await
    }

    pub async fn code_lens(
        &self,
        pane: usize,
        file_path: String,
        version: usize,
        index: usize,
        generation: u64,
        mode: String,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::CodeLens {
            pane,
            file_path,
            version,
            index,
            generation,
            mode,
            reply,
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn mouse(
        &self,
        pane: usize,
        line: usize,
        display_column: usize,
        kind: GuiMouseKind,
        click_count: u8,
        shift: bool,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::Mouse {
            pane,
            line,
            display_column,
            kind,
            click_count,
            shift,
            reply,
        })
        .await
    }

    pub async fn select_tab(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectTab { index, reply })
            .await
    }

    pub async fn scroll(&self, pane: usize, lines: i32) -> Result<(), String> {
        self.request(|reply| GuiRequest::Scroll { pane, lines, reply })
            .await
    }

    pub async fn focus_pane(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::FocusPane { index, reply })
            .await
    }

    pub async fn select_picker(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectPicker { index, reply })
            .await
    }

    pub async fn select_completion(&self, index: usize, activate: bool) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectCompletion {
            index,
            activate,
            reply,
        })
        .await
    }

    pub async fn select_file_tree(&self, index: usize, activate: bool) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectFileTree {
            index,
            activate,
            reply,
        })
        .await
    }

    pub async fn select_problem(
        &self,
        kind: String,
        index: usize,
        activate: bool,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectProblem {
            kind,
            index,
            activate,
            reply,
        })
        .await
    }

    /// Actions: `select`, `toggle`, `open`, `apply`, `toggle-all`, `case`,
    /// `word`, `regex`, `field-find`, `field-replace`, `field-files`.
    pub async fn search_replace_row(&self, index: usize, action: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::SearchReplaceRow {
            index,
            action,
            reply,
        })
        .await
    }

    pub async fn select_lsp(&self, index: usize, activate: bool) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectLsp {
            index,
            activate,
            reply,
        })
        .await
    }

    /// A click in the debug panel: `activate`, `delete` or `toggle` on row `index`.
    pub async fn debug_panel_row(&self, index: usize, action: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::DebugPanelRow {
            index,
            action,
            reply,
        })
        .await
    }

    /// A click in the gutter: toggle the breakpoint on `line` (1-based).
    pub async fn toggle_breakpoint(&self, line: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::ToggleBreakpoint { line, reply })
            .await
    }

    /// A click on a fold marker in the gutter: toggle the fold on `line` (1-based).
    pub async fn toggle_fold(&self, line: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::ToggleFold { line, reply })
            .await
    }

    pub async fn select_debug_frame(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectDebugFrame { index, reply })
            .await
    }

    pub async fn select_ai_profile(
        &self,
        profile: String,
        model: Option<String>,
    ) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectAiProfile {
            profile,
            model,
            reply,
        })
        .await
    }

    pub async fn select_reasoning_effort(&self, effort: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectReasoningEffort { effort, reply })
            .await
    }

    pub async fn select_permission_mode(&self, mode: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectPermissionMode { mode, reply })
            .await
    }

    pub async fn replay_chat_tool(&self, tool_call_id: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::ReplayChatTool {
            tool_call_id,
            reply,
        })
        .await
    }

    pub async fn select_chat_message(&self, index: usize) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectChatMessage { index, reply })
            .await
    }

    pub async fn manage_queued_chat_input(&self, id: u64, action: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::ManageQueuedChatInput { id, action, reply })
            .await
    }

    pub async fn ai_policy(&self, action: String, target: Option<String>) -> Result<(), String> {
        self.request(|reply| GuiRequest::AiPolicy {
            action,
            target,
            reply,
        })
        .await
    }

    pub async fn editor_command(&self, command: String) -> Result<(), String> {
        self.request(|reply| GuiRequest::EditorCommand { command, reply })
            .await
    }

    pub async fn select_chat_agent(&self, agent_id: Option<String>) -> Result<(), String> {
        self.request(|reply| GuiRequest::SelectChatAgent { agent_id, reply })
            .await
    }

    pub fn shutdown(&self) {
        let _ = self.requests.send(GuiRequest::Shutdown);
    }

    async fn request<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<Result<T, String>>) -> GuiRequest,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.requests
            .send(request(reply_tx))
            .map_err(|_| "The Ovim editor thread has stopped".to_string())?;
        reply_rx
            .await
            .map_err(|_| "The Ovim editor thread closed the response".to_string())?
    }
}

// A workspace supplies search context without dismissing the startup dashboard.
async fn open_startup_file(editor: &mut Editor, file: Option<FileArg>) {
    if let Some(file) = file {
        let path = Path::new(&file.path);
        let result = if path.is_dir() {
            editor.set_workspace_root(path)
        } else {
            editor.load_file_async(path).await
        };
        if let Err(error) = result {
            editor.set_file_path(file.path.clone());
            editor.set_status_message(format!("Could not open {}: {error}", file.path));
        } else {
            if !path.is_dir() {
                if let Some(line) = file.line {
                    editor.buffer_mut().cursor_mut().set_position(
                        line.saturating_sub(1),
                        GraphemeCol(file.col.unwrap_or(1).saturating_sub(1)),
                    );
                    editor.buffer_mut().validate_cursor_position();
                }
                editor.set_mode(Mode::Normal);
            }
        }
    }
}

/// The GUI does not run the terminal renderer, which normally records the
/// buffer width used by the shared diff review layout. Keep that width in
/// sync with the focused GUI pane so split reviews reach its actual center.
fn update_diff_review_geometry(editor: &mut Editor) {
    let Some(window) = editor
        .window_manager()
        .and_then(|manager| manager.focused_window())
    else {
        return;
    };
    let width = window.width();
    let text_width = compute_text_width(editor, width);
    editor.set_last_layout(
        ovim_core::Rect {
            width,
            height: window.height(),
            ..Default::default()
        },
        width as usize - text_width,
        text_width,
        0,
    );
    editor.relayout_diff_review();
}

async fn run_editor(
    file: Option<FileArg>,
    resume: bool,
    services: EditorServices,
    mut requests: mpsc::UnboundedReceiver<GuiRequest>,
    updates: watch::Sender<Option<GuiSnapshot>>,
    terminal_requests: watch::Sender<Option<GuiTerminalRequest>>,
    ready: std_mpsc::SyncSender<Result<(), String>>,
) {
    let mut editor = Editor::new().with_services(services);
    editor.load_ai_chat_preference();
    editor.enable_diff_review_persistence();
    editor.enable_recent_files();
    if let Err(error) = editor.enable_lua() {
        editor.set_status_message(format!("Lua configuration: {error}"));
    }
    editor.language_catalog().install_as_process_catalog();

    open_startup_file(&mut editor, file).await;

    editor.set_ai_conversation_resume_enabled(resume);
    editor.enable_lsp();
    let mut tick_state = TickState::new();
    let mut tick = tokio::time::interval(TICK_RATE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut revision = 1u64;
    let mut dimensions = (120u16, 40u16);
    let mut projection_cache = GuiProjectionCache::default();

    handle_viewport_resize(&mut editor, dimensions.0, dimensions.1);
    update_diff_review_geometry(&mut editor);
    let mut last_snapshot = snapshot_with_cache(&editor, revision, &mut projection_cache);
    let mut last_render_version = editor.render_input_version();
    updates.send_replace(Some(last_snapshot.clone()));
    let _ = ready.send(Ok(()));

    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Some(request) = editor.tick(&mut tick_state).await.terminal_request {
                    dispatch_terminal_request(&mut editor, request, &terminal_requests);
                }
                update_diff_review_geometry(&mut editor);
                publish_if_changed(
                    &editor,
                    &mut revision,
                    &mut last_snapshot,
                    &mut last_render_version,
                    &updates,
                    &mut projection_cache,
                );
            }
            request = requests.recv() => {
                let Some(request) = request else { break; };
                if matches!(request, GuiRequest::Shutdown) {
                    break;
                }
                handle_request(
                    request,
                    &mut editor,
                    &mut dimensions,
                    &mut revision,
                    &mut projection_cache,
                ).await;
                update_diff_review_geometry(&mut editor);
                publish_if_changed(
                    &editor,
                    &mut revision,
                    &mut last_snapshot,
                    &mut last_render_version,
                    &updates,
                    &mut projection_cache,
                );
            }
        }
    }

    editor.close_current_file_lsp().await;
}

fn dispatch_terminal_request(
    editor: &mut Editor,
    request: TerminalRequest,
    terminal_requests: &watch::Sender<Option<GuiTerminalRequest>>,
) {
    match request {
        TerminalRequest::Session(session) => {
            if terminal_requests
                .send(Some(GuiTerminalRequest {
                    command: session.command,
                }))
                .is_err()
            {
                editor.set_status_message("Terminal frontend is not connected".to_string());
            }
        }
        TerminalRequest::Shell(_) => editor.set_status_message(
            "Use :term <command> to run shell commands in the GUI terminal".to_string(),
        ),
    }
}

fn publish_if_changed(
    editor: &Editor,
    revision: &mut u64,
    previous: &mut GuiSnapshot,
    previous_render_version: &mut u64,
    updates: &watch::Sender<Option<GuiSnapshot>>,
    projection_cache: &mut GuiProjectionCache,
) {
    let render_version = editor.render_input_version();
    // Quitting is shell state, not a render invalidation. It still has to cross
    // the GUI snapshot boundary so the webview can approve the native close.
    // Without this exception, `:qa!` succeeds after the confirmation dialog but
    // the application remains open because `should_quit` is never published.
    if render_version == *previous_render_version && editor.should_quit() == previous.should_quit {
        return;
    }
    *previous_render_version = render_version;
    // Compare at the current revision so time-based runtime ticks that did not
    // affect the visible projection produce no webview traffic or DOM work.
    let mut next = snapshot_with_cache(editor, *revision, projection_cache);
    if next == *previous {
        return;
    }
    *revision = revision.wrapping_add(1);
    next.revision = *revision;
    *previous = next.clone();
    updates.send_replace(Some(next));
}

fn set_gui_chat_input_cursor(editor: &mut Editor, offset: usize) -> Result<()> {
    if editor.mode() != Mode::AiChat {
        anyhow::bail!("AI chat is not active");
    }
    let Some(chat) = editor.ai_state.chat.as_mut() else {
        anyhow::bail!("AI chat is not open");
    };
    if offset > chat.input.len() || !chat.input.is_char_boundary(offset) {
        anyhow::bail!("Chat cursor offset is not a UTF-8 boundary");
    }
    chat.input_cursor = offset;
    chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
    Ok(())
}

fn activate_gui_ai_chat(editor: &mut Editor) -> Result<()> {
    if editor.mode() == Mode::AiChat {
        if let Some(chat) = editor.ai_state.chat.as_mut() {
            chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
        }
        return Ok(());
    }

    // A workbench navigation action supersedes a transient picker. Otherwise
    // the picker would remain latent and reclaim focus when chat closes.
    if editor.picker().is_some() {
        editor.close_picker();
        if editor.mode() == Mode::Picker {
            editor.set_mode(Mode::Normal);
        }
    }

    editor.open_ai_chat(ovim_core::ai::chat_types::ChatOpts {
        name: "chat".into(),
        allow_edits: true,
        ..Default::default()
    })
}

fn draft_vector_feedback(editor: &mut Editor, feedback: &str) -> Result<()> {
    let feedback = feedback.trim();
    if feedback.is_empty() {
        anyhow::bail!("Vector feedback cannot be empty");
    }
    if feedback.len() > 8 * 1024 {
        anyhow::bail!("Vector feedback exceeds 8 KiB");
    }
    let file_name = editor
        .buffer()
        .file_path()
        .filter(|path| {
            Path::new(path)
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("strok"))
        })
        .map(|path| {
            Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("vector.strok")
                .to_string()
        })
        .ok_or_else(|| anyhow::anyhow!("The active buffer is not a .strok document"))?;
    if editor.ai_state.chat.is_none() {
        editor.open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())?;
    } else {
        editor.set_mode(Mode::AiChat);
    }
    let chat = editor
        .ai_state
        .chat
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("AI chat could not be opened"))?;
    let prompt = format!(
        "Vector review for `{file_name}`:\n\n{feedback}\n\nUpdate the `.strok` source using Strøk's inspect/audit loop."
    );
    if !chat.input.trim().is_empty() {
        chat.input.push_str("\n\n");
    }
    chat.input.push_str(&prompt);
    chat.input_cursor = chat.input.len();
    chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
    refresh_after_input(editor);
    Ok(())
}

fn projected_workspace_path(editor: &Editor) -> Option<std::path::PathBuf> {
    editor
        .file_tree()
        .root_path()
        .map(Path::to_path_buf)
        .or_else(|| {
            editor
                .buffer()
                .file_path()
                .and_then(|path| Path::new(path).parent())
                .map(Path::to_path_buf)
        })
}

async fn handle_request(
    request: GuiRequest,
    editor: &mut Editor,
    dimensions: &mut (u16, u16),
    revision: &mut u64,
    projection_cache: &mut GuiProjectionCache,
) {
    let reply = match request {
        GuiRequest::Snapshot {
            columns,
            rows,
            reply,
        } => {
            let next = (columns.max(20), rows.max(5));
            if *dimensions != next {
                *dimensions = next;
                handle_viewport_resize(editor, next.0, next.1);
            }
            update_diff_review_geometry(editor);
            let _ = reply.send(Ok(snapshot_with_cache(editor, *revision, projection_cache)));
            return;
        }
        GuiRequest::VectorSource { reply } => {
            let buffer = editor.buffer();
            let Some(path) = buffer.file_path() else {
                let _ = reply.send(Err("The active buffer has no file path".to_string()));
                return;
            };
            let path = Path::new(path);
            if !path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("strok"))
            {
                let _ = reply.send(Err("The active buffer is not a .strok document".to_string()));
                return;
            }
            let source = buffer.rope().to_string();
            if source.len() > 4 * 1024 * 1024 {
                let _ = reply.send(Err(
                    "The Strøk document exceeds the 4 MiB preview limit".to_string()
                ));
                return;
            }
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("vector.strok")
                .to_string();
            let _ = reply.send(Ok(GuiVectorSource { source, file_name }));
            return;
        }
        GuiRequest::VectorFeedback { feedback, reply } => {
            let result = draft_vector_feedback(editor, &feedback);
            (reply, result)
        }
        GuiRequest::WorkspaceDirectory { reply } => {
            let directory = projected_workspace_path(editor)
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)
                .map_err(|error| format!("Could not determine the workspace directory: {error}"));
            let _ = reply.send(directory);
            return;
        }
        GuiRequest::DiffComment {
            pane,
            buffer_id,
            comment,
            reply,
        } => (
            reply,
            diff::add_comment(editor, pane, buffer_id, comment).map_err(anyhow::Error::msg),
        ),
        GuiRequest::DiffAction {
            pane,
            buffer_id,
            action,
            reply,
        } => {
            let result = diff::perform_diff_action(editor, pane, buffer_id, &action)
                .map_err(anyhow::Error::msg);
            (reply, result)
        }
        GuiRequest::OpenDiffSource {
            pane,
            buffer_id,
            path,
            line,
            side,
            definition_column,
            reply,
        } => {
            let result = if let Some(column) = definition_column {
                diff::goto_diff_definition(editor, pane, buffer_id, &path, line, &side, column)
            } else {
                diff::open_diff_source(editor, pane, buffer_id, &path, line, &side)
            }
            .map_err(anyhow::Error::msg);
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::Key { input, reply } => {
            let result = input.into_core().and_then(|event| match event {
                Some(event) => InputHandler::handle_key_event_no_dirty(editor, event),
                None => Ok(()),
            });
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::OpenAiChat { reply } => {
            let result = activate_gui_ai_chat(editor);
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::UpdateChatInput {
            expected_input,
            expected_cursor,
            input,
            cursor,
            action,
            reply,
        } => {
            let mut result = editor
                .replace_ai_chat_input(&expected_input, expected_cursor, input, cursor)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Chat draft changed before the GUI edit arrived"));
            if result.is_ok() {
                if let Some(action) = action {
                    result = action.into_core().and_then(|event| match event {
                        Some(event) => InputHandler::handle_key_event_no_dirty(editor, event),
                        None => Ok(()),
                    });
                }
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            let result = result
                .map(|()| GuiChatInputState {
                    input: editor.ai_chat_input().to_string(),
                    cursor: editor.ai_chat_input_cursor(),
                    revision: *revision,
                })
                .map_err(|error| error.to_string());
            let _ = reply.send(result);
            return;
        }
        GuiRequest::ManageQueuedChatInput { id, action, reply } => {
            let changed = match action.as_str() {
                "select" => Ok(editor.select_queued_ai_chat_input(id)),
                "recall" => Ok(editor.recall_queued_ai_chat_input(id)),
                "remove" => Ok(editor.discard_queued_ai_chat_input(id)),
                _ => Err(anyhow::anyhow!("Unknown queued message action: {action}")),
            };
            let result = changed.and_then(|changed| {
                changed
                    .then_some(())
                    .ok_or_else(|| anyhow::anyhow!("Queued message no longer exists"))
            });
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::AiPolicy {
            action,
            target,
            reply,
        } => {
            let changed = match action.as_str() {
                "approve-tool" | "deny-tool" | "approve-tool-remember" => {
                    let allow = action != "deny-tool";
                    if editor.ai_chat_has_pending_no_repo_folder_approval() {
                        editor.ai_chat_resolve_pending_no_repo_folder_approval(allow)
                    } else if action == "approve-tool-remember"
                        && !editor.ai_chat_pending_tool_approval_can_remember()
                    {
                        false
                    } else {
                        editor.ai_chat_resolve_pending_tool_approval(
                            allow,
                            action == "approve-tool-remember",
                        )
                    }
                }
                "approve-agent" | "deny-agent" => {
                    match target.as_deref().filter(|target| !target.is_empty()) {
                        Some(request_id) => {
                            match editor.ai_agent_resolve_approval_request(
                                request_id,
                                action == "approve-agent",
                            ) {
                                Ok(()) => true,
                                Err(error) => {
                                    let _ = reply.send(Err(error));
                                    return;
                                }
                            }
                        }
                        None => false,
                    }
                }
                "toggle-yolo" => editor.set_ai_chat_yolo_mode(!editor.ai_chat_yolo_mode()),
                "toggle-comprehension" => {
                    editor.toggle_ai_chat_comprehension_policy();
                    true
                }
                _ => false,
            };
            let result = changed.then_some(()).ok_or_else(|| {
                anyhow::anyhow!("Unknown or unavailable AI policy action: {action}")
            });
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::EditorCommand { command, reply } => {
            let result = match ovim_core::commands::execute_command_captured(editor, &command) {
                ovim_core::CommandResult::Success(success) => {
                    if let Some(message) = success.message {
                        editor.set_status_message(message.into_owned());
                    }
                    Ok(())
                }
                ovim_core::CommandResult::Error(error) => {
                    editor.set_status_message(error.error.clone());
                    Err(anyhow::anyhow!(error.error))
                }
            };
            refresh_after_input(editor);
            editor.dispatch_pending_intents().await;
            (reply, result)
        }
        GuiRequest::ReplayChatTool {
            tool_call_id,
            reply,
        } => {
            let result = editor
                .replay_ai_chat_tool(&tool_call_id)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!(editor.status_message().to_owned()));
            refresh_after_input(editor);
            (reply, result)
        }
        GuiRequest::SelectChatMessage { index, reply } => {
            let result = editor
                .ai_chat_history_select_index(index)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown chat message: {index}"));
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SelectChatAgent { agent_id, reply } => {
            let result = editor
                .select_ai_agent_for_navigation(agent_id.as_deref())
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown delegated agent"));
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::AttachImageData { name, data, reply } => {
            let result = editor.attach_ai_chat_image_data(&name, data);
            if let Err(error) = &result {
                editor.set_status_message(format!("Image attachment: {error}"));
            }
            refresh_after_input(editor);
            (reply, result)
        }
        GuiRequest::AttachImages { paths, reply } => {
            let result = attach_chat_images(editor, &paths);
            if let Err(error) = &result {
                editor.set_status_message(format!("Image attachment: {error}"));
            }
            refresh_after_input(editor);
            (reply, result)
        }
        GuiRequest::Paste { text, reply } => {
            let result = editor.handle_paste_event(&text);
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::PositionWalkthrough {
            current,
            rows,
            reply,
        } => {
            if editor
                .ai_code_explanation_view()
                .is_some_and(|view| view.current == current)
            {
                editor.position_code_explanation(rows);
            }
            (reply, Ok(()))
        }
        GuiRequest::SetCursor {
            pane,
            line,
            display_column,
            reply,
        } => {
            if !editor.focus_window(pane) {
                let _ = reply.send(Err(format!("Unknown editor pane: {pane}")));
                return;
            }
            leave_modal_mode_for_click(editor);
            let column = pointer_grapheme_column(editor, line, display_column);
            editor.place_cursor_from_pointer(line, column);
            editor.update_scroll_offset();
            refresh_after_input(editor);
            (reply, Ok(()))
        }
        GuiRequest::CodeLens {
            pane,
            file_path,
            version,
            index,
            generation,
            mode,
            reply,
        } => {
            let result = if !editor.focus_window(pane) {
                Err(anyhow::anyhow!("Unknown editor pane: {pane}"))
            } else {
                let mode = match mode.as_str() {
                    "run" => Ok(ovim_core::launch::LaunchMode::Run),
                    "debug" => Ok(ovim_core::launch::LaunchMode::Debug),
                    _ => Err(anyhow::anyhow!("Unknown code lens action: {mode}")),
                };
                mode.and_then(|mode| {
                    editor.activate_code_lens(&file_path, version, index, generation, mode)
                })
            };
            refresh_after_input(editor);
            (reply, result)
        }
        GuiRequest::Mouse {
            pane,
            line,
            display_column,
            kind,
            click_count,
            shift,
            reply,
        } => {
            if !editor.focus_window(pane) {
                let _ = reply.send(Err(format!("Unknown editor pane: {pane}")));
                return;
            }
            let column = pointer_grapheme_column(editor, line, display_column);
            match kind {
                GuiMouseKind::Down => {
                    // Shift-press extends a running selection; every other press
                    // starts from Normal/Insert like a plain click does.
                    if !(shift && editor.mode().is_visual()) {
                        leave_modal_mode_for_click(editor);
                    }
                    editor.pointer_press(line, column, click_count, shift);
                }
                GuiMouseKind::Drag => editor.pointer_drag(line, column),
                GuiMouseKind::Up => {
                    // The release position is the last drag position.
                    editor.pointer_drag(line, column);
                    editor.pointer_release();
                }
            }
            editor.update_scroll_offset();
            refresh_after_input(editor);
            (reply, Ok(()))
        }
        GuiRequest::SetChatInputCursor { offset, reply } => {
            let result = set_gui_chat_input_cursor(editor, offset);
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SetChatInputWidth { columns, reply } => {
            let result = if editor.mode() != Mode::AiChat {
                Err(anyhow::anyhow!("AI chat is not active"))
            } else if columns == 0 || columns > 4096 {
                Err(anyhow::anyhow!("Chat input width is out of range"))
            } else {
                editor.render_cache.ai_chat_input_content_width = columns;
                Ok(())
            };
            (reply, result)
        }
        GuiRequest::RemoveChatImage { index, reply } => {
            let result = editor
                .remove_ai_chat_image(index)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown pending chat image: {index}"));
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SelectAiProfile {
            profile,
            model,
            reply,
        } => {
            let result = if editor.mode() != Mode::AiChat {
                Err(anyhow::anyhow!("AI chat is not active"))
            } else if match model.as_deref() {
                Some(model) => editor.ai_select_chat_model(&profile, model),
                None => editor.ai_select_chat_profile(&profile),
            } {
                if let Some(chat) = editor.ai_state.chat.as_mut() {
                    chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
                }
                refresh_after_input(editor);
                Ok(())
            } else {
                Err(anyhow::anyhow!("Could not select AI profile/model; stop any active turn and check the selection"))
            };
            (reply, result)
        }
        GuiRequest::SelectReasoningEffort { effort, reply } => {
            let result = if editor.mode() != Mode::AiChat {
                Err(anyhow::anyhow!("AI chat is not active"))
            } else if editor.set_ai_chat_reasoning_effort(&effort) {
                if let Some(chat) = editor.ai_state.chat.as_mut() {
                    chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
                }
                refresh_after_input(editor);
                Ok(())
            } else {
                Err(anyhow::anyhow!("Unknown reasoning effort: {effort}"))
            };
            (reply, result)
        }
        GuiRequest::SelectPermissionMode { mode, reply } => {
            let result = if editor.mode() != Mode::AiChat {
                Err(anyhow::anyhow!("AI chat is not active"))
            } else if editor.set_ai_chat_permission_mode(&mode) {
                if let Some(chat) = editor.ai_state.chat.as_mut() {
                    chat.focus = ovim_core::ai::chat_types::ChatFocus::TextInput;
                }
                refresh_after_input(editor);
                Ok(())
            } else {
                Err(anyhow::anyhow!(editor.status_message().to_string()))
            };
            (reply, result)
        }
        GuiRequest::SelectTab { index, reply } => {
            editor.goto_tab(index);
            refresh_after_input(editor);
            (reply, Ok(()))
        }
        GuiRequest::Scroll { pane, lines, reply } => {
            // Direct viewport scroll: no key dispatch, so it works in any mode and
            // never touches pending operators, macros, completions or focus.
            let delta = isize::try_from(lines.clamp(-MAX_GUI_SCROLL_LINES, MAX_GUI_SCROLL_LINES))
                .unwrap_or_default();
            let result = editor
                .scroll_window_viewport(pane, delta)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown editor pane: {pane}"));
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::FocusPane { index, reply } => {
            let result = editor
                .focus_window(index)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown editor pane: {index}"));
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SelectPicker { index, reply } => {
            let result = editor
                .picker()
                .is_some_and(|picker| index < picker.filtered_result_count())
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown picker item: {index}"));
            if result.is_ok()
                && let Some(picker) = editor.picker_mut()
            {
                picker.set_selected_index(index);
            }
            let result = if result.is_ok() {
                InputHandler::handle_key_event_no_dirty(
                    editor,
                    ovim_core::key::KeyEvent::new(
                        ovim_core::key::KeyCode::Enter,
                        ovim_core::key::Modifiers::NONE,
                    ),
                )
            } else {
                result
            };
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::SelectFileTree {
            index,
            activate,
            reply,
        } => {
            editor.file_tree_mut().set_selected_index(index);
            editor.set_mode(Mode::FileTree);
            if activate {
                editor.open_file_from_tree();
            }
            refresh_after_input(editor);
            (reply, Ok(()))
        }
        GuiRequest::SelectCompletion {
            index,
            activate,
            reply,
        } => {
            let result = editor
                .completion_menu_mut()
                .select_index(index)
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown completion item: {index}"));
            if result.is_ok() {
                if activate {
                    editor.accept_completion();
                }
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SelectProblem {
            kind,
            index,
            activate,
            reply,
        } => {
            let result = match kind.as_str() {
                "quickfix" => {
                    editor.quickfix_list_mut().set_selected(index);
                    if activate {
                        editor.jump_to_quickfix_entry();
                    }
                    Ok(())
                }
                "location" => {
                    editor.location_list_mut().set_selected(index);
                    if activate {
                        editor.jump_to_location_entry();
                    }
                    Ok(())
                }
                _ => Err(anyhow::anyhow!("Unknown problem list: {kind}")),
            };
            if result.is_ok() {
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::SelectLsp {
            index,
            activate,
            reply,
        } => {
            let result = if let Some(panel) = editor.lsp_manager_panel_mut() {
                if index < panel.entries.len() {
                    panel.selected_index = index;
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Unknown LSP entry: {index}"))
                }
            } else {
                Err(anyhow::anyhow!("The LSP manager is not open"))
            };
            let result = if activate && result.is_ok() {
                InputHandler::handle_key_event_no_dirty(
                    editor,
                    ovim_core::key::KeyEvent::new(
                        ovim_core::key::KeyCode::Enter,
                        ovim_core::key::Modifiers::NONE,
                    ),
                )
            } else {
                result
            };
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::SearchReplaceRow {
            index,
            action,
            reply,
        } => {
            use crate::editor::search_replace::SearchReplaceField;
            use ovim_core::key::{KeyCode, KeyEvent, Modifiers};
            let result: anyhow::Result<()> = (|| {
                let Some(panel) = editor.search_replace_panel_mut() else {
                    return Err(anyhow::anyhow!("Replace in files is not open"));
                };
                if index < panel.row_count() {
                    panel.selected = index;
                }
                match action.as_str() {
                    "select" => {}
                    "toggle" => panel.toggle_selected(),
                    "toggle-all" => panel.toggle_all(),
                    "case" => {
                        panel.case_sensitive = !panel.case_sensitive;
                        panel.mark_dirty_now();
                    }
                    "word" => {
                        panel.whole_word = !panel.whole_word;
                        panel.mark_dirty_now();
                    }
                    "regex" => {
                        panel.regex = !panel.regex;
                        panel.mark_dirty_now();
                    }
                    "field-find" => panel.focus = SearchReplaceField::Find,
                    "field-replace" => panel.focus = SearchReplaceField::Replace,
                    "field-files" => panel.focus = SearchReplaceField::Files,
                    "open" | "apply" => {}
                    other => return Err(anyhow::anyhow!("Unknown replace action: {other}")),
                }
                Ok(())
            })();
            let result = match (result, action.as_str()) {
                (Ok(()), "open") => {
                    if let Some(panel) = editor.search_replace_panel_mut() {
                        panel.focus = SearchReplaceField::Results;
                    }
                    InputHandler::handle_key_event_no_dirty(
                        editor,
                        KeyEvent::new(KeyCode::Enter, Modifiers::NONE),
                    )
                }
                (Ok(()), "apply") => InputHandler::handle_key_event_no_dirty(
                    editor,
                    KeyEvent::new(KeyCode::Enter, Modifiers::ALT),
                ),
                (other, _) => other,
            };
            if result.is_ok() {
                refresh_after_input(editor);
                editor.dispatch_pending_intents().await;
            }
            (reply, result)
        }
        GuiRequest::DebugPanelRow {
            index,
            action,
            reply,
        } => {
            let rows = editor.debug_panel_rows().len();
            let result = if index >= rows {
                Err(anyhow::anyhow!("Unknown debug panel row: {index}"))
            } else {
                editor.dap_manager_mut().state.panel.cursor = index;
                match action.as_str() {
                    "activate" => editor.debug_panel_activate(),
                    "delete" => editor.debug_panel_delete(),
                    "toggle" => editor.debug_panel_toggle_enabled(),
                    other => ovim_core::log_debug!("gui", "unknown debug panel action {other}"),
                }
                refresh_after_input(editor);
                Ok(())
            };
            (reply, result)
        }
        GuiRequest::ToggleBreakpoint { line, reply } => {
            let path = editor.buffer().file_path().map(std::path::PathBuf::from);
            let result = match path {
                Some(path) if line >= 1 => {
                    editor.toggle_breakpoint_at(&path, line as u64);
                    refresh_after_input(editor);
                    Ok(())
                }
                _ => Err(anyhow::anyhow!("No file to set a breakpoint in")),
            };
            (reply, result)
        }
        GuiRequest::ToggleFold { line, reply } => {
            let result = if line >= 1 && editor.toggle_fold_at_gutter(line - 1) {
                refresh_after_input(editor);
                Ok(())
            } else {
                Err(anyhow::anyhow!("No fold starts on line {line}"))
            };
            (reply, result)
        }
        GuiRequest::SelectDebugFrame { index, reply } => {
            let result = (index < editor.debug_state().stack_frames.len())
                .then_some(())
                .ok_or_else(|| anyhow::anyhow!("Unknown debug frame: {index}"));
            if result.is_ok() {
                editor.select_stack_frame(index);
                refresh_after_input(editor);
            }
            (reply, result)
        }
        GuiRequest::Shutdown => unreachable!(),
    };

    let (sender, result) = reply;
    let response = result.map_err(|error| error.to_string());
    let _ = sender.send(response);
}
