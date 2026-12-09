//! Serializable view-model and input DTOs shared between the GUI bridge and desktop frontends.

use super::diff;
use super::picker_preview;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiKeyInput {
    pub key: String,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub meta: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiAgentOption {
    pub id: String,
    pub task_name: String,
    pub lifecycle: String,
    pub model: String,
    pub depth: usize,
}

pub type GuiAiProfileOption = ovim_core::ai::AiChatModelOption;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiChatSetup {
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub masked_input: Option<String>,
    pub input_cursor: Option<usize>,
    pub error: Option<String>,
    pub actions: Vec<GuiChatSetupAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiChatSetupAction {
    pub label: String,
    pub key: String,
    /// Secondary line explaining the choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A pointer gesture's phase on the editor text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuiMouseKind {
    Down,
    Drag,
    Up,
}

impl GuiKeyInput {
    /// Converts the browser key to a core key event. `Ok(None)` means the key
    /// has no editor meaning (CapsLock, AltGraph, Dead, Insert, bare modifiers...)
    /// and must be dropped without dispatching or reporting an error.
    pub(super) fn into_core(self) -> Result<Option<ovim_core::key::KeyEvent>> {
        use ovim_core::key::{KeyCode, KeyEvent, Modifiers};

        let code = match self.key.as_str() {
            "Enter" => KeyCode::Enter,
            "Escape" => KeyCode::Esc,
            "Tab" if self.shift => KeyCode::BackTab,
            "Tab" => KeyCode::Tab,
            "Backspace" => KeyCode::Backspace,
            "Delete" => KeyCode::Delete,
            "ArrowLeft" => KeyCode::Left,
            "ArrowRight" => KeyCode::Right,
            "ArrowUp" => KeyCode::Up,
            "ArrowDown" => KeyCode::Down,
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            "PageUp" => KeyCode::PageUp,
            "PageDown" => KeyCode::PageDown,
            key if key.starts_with('F')
                && key.len() > 1
                && key[1..].bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                key[1..]
                    .parse::<u8>()
                    .ok()
                    .filter(|number| (1..=24).contains(number))
                    .map(KeyCode::F)
                    .unwrap_or(KeyCode::Null)
            }
            key => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => KeyCode::Char(ch),
                    // Named keys with no editor meaning (CapsLock, AltGraph, Dead,
                    // Insert, Unidentified, Fn, ...) are not errors.
                    _ if key.bytes().all(|byte| byte.is_ascii_alphanumeric()) => return Ok(None),
                    _ => anyhow::bail!("Unsupported GUI key: {key}"),
                }
            }
        };

        let mut modifiers = Modifiers::NONE;
        if self.shift {
            modifiers |= Modifiers::SHIFT;
        }
        if self.control {
            modifiers |= Modifiers::CONTROL;
        }
        if self.alt {
            modifiers |= Modifiers::ALT;
        }
        if self.meta {
            modifiers |= Modifiers::SUPER;
        }
        Ok(Some(KeyEvent::new(code, modifiers)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiSnapshot {
    pub revision: u64,
    pub mode: String,
    pub dashboard: bool,
    pub file_path: Option<String>,
    pub file_name: String,
    pub workspace_path: Option<String>,
    pub project_name: String,
    pub language: String,
    pub encoding: String,
    pub line_ending: String,
    pub modified: bool,
    pub has_unsaved_changes: bool,
    pub buffer_revision: usize,
    pub read_only: bool,
    pub selection_text: Option<String>,
    pub cursor: GuiCursor,
    pub horizontal_offset: usize,
    pub wrap: bool,
    pub tab_width: usize,
    pub expand_tab: bool,
    pub first_line: usize,
    pub total_lines: usize,
    pub lines: Vec<GuiLine>,
    pub layout: GuiLayoutNode,
    pub panes: Vec<GuiPane>,
    pub tabs: Vec<GuiTab>,
    pub git_branch: Option<String>,
    /// Register of the macro being recorded (`q` for `qq`), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
    /// Enclosing symbols of the cursor (class, method), outermost first.
    pub symbol_breadcrumbs: Vec<GuiBreadcrumb>,
    pub git_changes: GuiGitChanges,
    pub diagnostics: GuiDiagnostics,
    pub lsp_status: String,
    pub status_message: String,
    pub prompt: Option<GuiPrompt>,
    pub picker: Option<GuiPicker>,
    pub completion: Option<GuiCompletion>,
    pub hover: Option<GuiHover>,
    /// Parameter hints for the call being typed (insert mode).
    pub signature_help: Option<GuiSignatureHelp>,
    pub file_tree: Option<GuiFileTree>,
    pub ai_chat: Option<GuiAiChat>,
    pub test_panel: Option<GuiTestPanel>,
    pub problems: Option<GuiProblemList>,
    pub lsp_manager: Option<GuiLspManager>,
    pub search_replace: Option<GuiSearchReplace>,
    pub debug: Option<GuiDebugPanel>,
    pub run_console: Option<GuiRunConsole>,
    pub theme: GuiTheme,
    pub should_quit: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCursor {
    pub line: usize,
    pub column: usize,
    pub display_column: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiLine {
    pub number: usize,
    pub continuation: bool,
    pub display_start: usize,
    pub current: bool,
    pub segments: Vec<GuiSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eol_decorations: Vec<GuiEolDecoration>,
    pub code_lenses: Vec<GuiCodeLens>,
    pub git: Option<String>,
    pub diagnostic: Option<String>,
    pub diff: Option<String>,
    /// `enabled`, `conditional` or `disabled` when the line has a breakpoint.
    pub breakpoint: Option<String>,
    /// The debugger is stopped on this line.
    pub executing: bool,
    /// Number of lines hidden below this line by a closed fold.
    pub folded: Option<usize>,
    /// Fold gutter mark of the innermost fold around the line: `open` and
    /// `closed` on its header, `inside` on the lines below it.
    pub fold: Option<String>,
}

/// An end-of-line annotation (live inline debug variable values or test result badges).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiEolDecoration {
    pub text: String,
    /// `debugValue`, `testPass`, `testFail`, or `testResult`.
    pub kind: String,
}

/// A lens label and the exact document revision it was rendered for.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCodeLens {
    pub index: usize,
    pub generation: u64,
    pub title: String,
    pub mode: String,
    pub file_path: String,
    pub version: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GuiLayoutNode {
    Pane {
        pane: usize,
    },
    Split {
        direction: String,
        ratio: f32,
        first: Box<GuiLayoutNode>,
        second: Box<GuiLayoutNode>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiPane {
    pub index: usize,
    pub buffer_id: u64,
    pub focused: bool,
    pub file_name: String,
    pub modified: bool,
    pub cursor: GuiCursor,
    pub first_line: usize,
    pub scroll_subrow: usize,
    pub horizontal_offset: usize,
    pub total_lines: usize,
    pub lines: Vec<GuiLine>,
    pub markdown: Option<GuiMarkdownDocument>,
    pub diff_review: Option<diff::GuiDiffDocument>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiMarkdownDocument {
    pub text: String,
    pub view_lines: Vec<usize>,
    pub highlights: Vec<Vec<GuiMarkdownHighlight>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GuiMarkdownHighlight {
    pub start: usize,
    pub end: usize,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiSegment {
    pub text: String,
    pub cells: usize,
    pub token: Option<String>,
    pub cursor: bool,
    pub selected: bool,
    pub search_match: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTab {
    pub id: u64,
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub modified: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiGitChanges {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiDiagnostics {
    pub errors: usize,
    pub warnings: usize,
    pub information: usize,
    pub hints: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiPrompt {
    pub prefix: String,
    pub text: String,
    pub cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiPicker {
    pub title: String,
    pub query: String,
    pub file_filter: Option<String>,
    pub selected: usize,
    pub total: usize,
    pub items: Vec<GuiPickerItem>,
    /// The picker lists files or locations, so it has a code pane.
    pub shows_preview: bool,
    /// Code around the selected result, once its file has loaded.
    pub preview: Option<picker_preview::GuiPickerPreview>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiPickerItem {
    pub index: usize,
    pub display: String,
    pub location: String,
    pub detail: Option<String>,
    pub matched: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCompletion {
    pub selected: usize,
    /// Number of items matching, of which `items` is the visible window.
    pub total: usize,
    pub items: Vec<GuiCompletionItem>,
    /// Markdown for the side popup: signature and documentation of the
    /// selected item.
    pub documentation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCompletionItem {
    pub index: usize,
    pub label: String,
    /// Text right after the label (`labelDetails.detail`, e.g. a signature).
    pub detail: Option<String>,
    /// Right-aligned dimmed text (`labelDetails.description`, e.g. a package).
    pub description: Option<String>,
    pub kind: Option<String>,
    /// One-cell glyph and colour family of the kind.
    pub kind_glyph: String,
    pub kind_class: String,
    pub deprecated: bool,
    /// Char positions of `label` matched by what the user typed.
    pub matched: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiSignatureHelp {
    /// Signature text before / of / after the active parameter.
    pub before: String,
    pub active: String,
    pub after: String,
    pub documentation: Option<String>,
    pub signature_index: usize,
    pub signature_count: usize,
    pub line: usize,
    pub display_column: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiHover {
    pub content: String,
    pub line: Option<usize>,
    pub display_column: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiFileTree {
    pub reveal_generation: u32,
    pub root: String,
    pub selected: usize,
    pub items: Vec<GuiFileTreeItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiFileTreeItem {
    pub index: usize,
    pub name: String,
    pub path: String,
    pub depth: usize,
    pub directory: bool,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiAiChat {
    pub external_agent: bool,
    pub external_question: bool,
    pub profile: String,
    pub model: String,
    pub pending_code_attachment: Option<GuiCodeAttachment>,
    pub pending_diff_comments: Option<String>,
    pub profiles: Vec<GuiAiProfileOption>,
    pub reasoning_effort: String,
    pub reasoning_effort_selection: String,
    pub reasoning_effort_default: String,
    pub reasoning_efforts: Vec<String>,
    pub permission_mode: Option<String>,
    pub permission_modes: Vec<ovim_core::ai::AiPermissionModeOption>,
    pub yolo_mode: bool,
    pub shell_allowed: bool,
    pub comprehension_policy: String,
    pub comprehension_checkpoint: Option<String>,
    pub activity: String,
    pub live_status: Option<String>,
    pub waiting: bool,
    pub input: String,
    pub input_cursor: usize,
    pub pending_images: Vec<String>,
    pub queued_inputs: Vec<GuiQueuedChatInput>,
    pub setup: Option<GuiChatSetup>,
    pub messages: Vec<GuiChatMessage>,
    pub streaming: Option<String>,
    pub streaming_thinking: Option<String>,
    pub thinking_live: bool,
    pub focus: String,
    pub agents: Vec<GuiAgentOption>,
    pub selected_agent_id: Option<String>,
    pub followed_agent_id: Option<String>,
    pub agent_cursor: usize,
    pub approval: Option<String>,
    /// Whether the pending approval can be remembered (core only supports it
    /// for a parked tool approval).
    pub approval_can_remember: bool,
    /// Oldest pending approval of a delegated child agent, if any.
    pub agent_approval: Option<GuiAgentApproval>,
    pub code_explanation: Option<GuiCodeExplanation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiAgentApproval {
    /// Request event the decision targets; sent back so a decision can never
    /// retarget to a different child that became oldest in the meantime.
    pub request_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCodeAttachment {
    pub buffer_id: u64,
    pub label: String,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub linewise: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiQueuedChatInput {
    pub id: u64,
    pub kind: String,
    pub content: String,
    pub image_count: usize,
    pub has_code_attachment: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiCodeExplanation {
    pub answer_in_progress: bool,
    pub current: usize,
    pub total: usize,
    pub page: GuiCodeExplanationPage,
    pub discussion: GuiCodeExplanationDiscussion,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GuiCodeExplanationPage {
    Concept {
        title: String,
        body: String,
    },
    Code {
        path: String,
        start_line: usize,
        end_line: usize,
        comment: String,
    },
    Diff {
        title: String,
        old_path: Option<String>,
        new_path: Option<String>,
        comment: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GuiCodeExplanationDiscussion {
    Navigating {
        question_count: usize,
        exchange_total: usize,
        latest_question: Option<String>,
        latest_answer: Option<String>,
        latest_failed: bool,
    },
    Composing {
        input: String,
        cursor: usize,
        question_count: usize,
    },
    Answering {
        question: String,
        answer: String,
        question_count: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiChatMessage {
    pub id: String,
    pub index: usize,
    pub selected: bool,
    pub role: String,
    pub content: String,
    pub attachment: Option<String>,
    pub model: Option<String>,
    pub tool_name: Option<String>,
    pub tool_summary: Option<String>,
    pub replay_tool_call_id: Option<String>,
    pub replay_label: Option<String>,
    pub tools: Vec<String>,
    pub images: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTestPanel {
    /// Test watch is on: impacted tests run on save.
    pub watch: bool,
    /// The latest run. `None` before the first test run.
    pub run: Option<GuiTestRun>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTestRun {
    pub scope: String,
    pub command: String,
    pub directory: String,
    pub status: String,
    pub elapsed_ms: u64,
    pub summary: Option<String>,
    pub failure: Option<GuiTestFailure>,
    pub truncated: usize,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTestFailure {
    pub message: String,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiProblemList {
    pub kind: String,
    pub title: String,
    pub selected: usize,
    pub total: usize,
    pub items: Vec<GuiProblem>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiProblem {
    pub index: usize,
    pub severity: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GuiBreadcrumb {
    pub name: String,
    pub kind: String,
}

/// The "Replace in files" review panel.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiSearchReplace {
    pub find: String,
    pub replace: String,
    pub files: String,
    /// `find`, `replace`, `files` or `results`.
    pub focus: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub searching: bool,
    pub searched: bool,
    pub truncated: bool,
    pub error: Option<String>,
    pub total_matches: usize,
    pub checked_matches: usize,
    pub file_count: usize,
    pub selected: usize,
    pub rows: Vec<GuiSearchReplaceRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiSearchReplaceRow {
    pub index: usize,
    /// `file` or `match`.
    pub kind: String,
    /// `checked`, `unchecked` or (files only) `partial`.
    pub state: String,
    pub path: String,
    pub line: usize,
    /// Matches in the file (file rows only).
    pub count: usize,
    pub before: String,
    pub matched: String,
    pub replacement: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiLspManager {
    pub filter: String,
    pub selected: usize,
    pub show_detail: bool,
    pub items: Vec<GuiLspEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiLspEntry {
    pub index: usize,
    pub language: String,
    pub section: String,
    pub command: Option<String>,
    pub state: Option<String>,
    pub installing: Option<String>,
    pub install_hint: Option<String>,
    pub extensions: Vec<String>,
    pub root_markers: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiDebugPanel {
    pub running: bool,
    pub reason: Option<String>,
    pub execution_line: Option<u64>,
    pub supports_restart_frame: bool,
    pub supports_step_back: bool,
    pub supports_redefine_classes: bool,
    pub supports_data_breakpoints: bool,
    pub supports_step_in_targets: bool,
    pub deadlocks: Vec<String>,
    pub step_in_targets: Vec<GuiDebugStepInTarget>,
    pub stack: Vec<GuiDebugFrame>,
    /// Variables, watches, watchpoints, breakpoints and exception filters
    /// (everything but the call stack), with `index` addressing the TUI panel's row list.
    pub rows: Vec<GuiDebugRow>,
    pub output: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiDebugStepInTarget {
    pub id: u64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiDebugRow {
    /// Row index for `gui_debug_panel_row`.
    pub index: usize,
    /// `header`, `note`, `variable`, `watch`, `breakpoint` or `exception`.
    pub kind: String,
    pub depth: usize,
    pub label: String,
    pub value: Option<String>,
    pub type_name: Option<String>,
    /// Variables and watches with children.
    pub expandable: bool,
    pub expanded: bool,
    /// Breakpoints and exception filters: switched on.
    pub enabled: Option<bool>,
    pub conditional: bool,
    /// Thread rows: the thread whose stack and variables are shown.
    pub selected: bool,
}

/// The run console: output of builds, runs and debug sessions, kept after
/// the process exits.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiRunConsole {
    pub title: String,
    /// `run` or `debug`.
    pub mode: String,
    /// `running`, `succeeded`, `failed`, `stopped`, or `error`.
    pub status: String,
    pub status_text: String,
    pub active: bool,
    pub command: String,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    /// 1-based position of the viewed run in the history.
    pub run_index: usize,
    pub run_count: usize,
    /// Lines dropped from the front (retention cap plus snapshot window).
    pub truncated: usize,
    /// Index of `lines[0]` within the run, for `:RunJump`.
    pub first_index: usize,
    pub lines: Vec<GuiRunLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiRunLine {
    /// `stdout`, `stderr`, `build`, `system`, or `debugger`.
    pub kind: String,
    pub text: String,
    /// Points at a source location (stack frame, compiler error).
    pub jumpable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiDebugFrame {
    pub index: usize,
    pub name: String,
    pub file: String,
    pub line: u64,
    pub selected: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subtle: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTheme {
    pub name: String,
    pub background: String,
    pub foreground: String,
    pub surface: String,
    pub surface_selected: String,
    pub border: String,
    pub accent: String,
    pub accent_foreground: String,
    pub muted: String,
    pub cursor_line: String,
    pub selection: String,
    pub search: String,
    pub error: String,
    pub warning: String,
    pub info: String,
    pub success: String,
    pub syntax: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GuiVectorSource {
    pub source: String,
    pub file_name: String,
}

/// Draft owned by the editor after an atomic composer edit and optional action.
/// `revision` is the last published snapshot; newer snapshots include this action.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiChatInputState {
    pub input: String,
    pub cursor: usize,
    pub revision: u64,
}

/// A frontend-owned terminal launch. Kept separate from snapshots so rendering
/// or reconnecting the snapshot stream never replays a process launch.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiTerminalRequest {
    pub command: Option<String>,
}
