//! Walkthrough step parsing, viewport-fit validation, source capture, and presentation layout.

use super::CodeExplanationSourceMetrics;
use crate::ai::tools::ToolResult;
use crate::editor::code_explanation::{
    comment_rows_for_viewport, concept_body_row_limit, concept_body_rows_for_viewport,
    CodeExplanationStep, MAX_WALKTHROUGH_COMMENT_BYTES, MAX_WALKTHROUGH_COMMENT_ROWS,
    MAX_WALKTHROUGH_CONCEPT_BODY_BYTES, MAX_WALKTHROUGH_CONCEPT_TITLE_CHARS, MAX_WALKTHROUGH_STEPS,
    MIN_UNCACHEABLE_WALKTHROUGH_FILE_BYTES,
};
use crate::editor::Editor;
use crate::native_diff::ChangeRef;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

impl Editor {
    pub(super) fn parse_code_explanation_steps(
        &self,
        arguments: &serde_json::Value,
    ) -> Result<Vec<CodeExplanationStep>, ToolResult> {
        let raw_steps = arguments
            .get("steps")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| ToolResult::Error("'steps' must be a non-empty array".to_string()))?;
        if raw_steps.is_empty() {
            return Err(ToolResult::Error(
                "'steps' must contain at least one walkthrough step".to_string(),
            ));
        }
        if raw_steps.len() > MAX_WALKTHROUGH_STEPS {
            return Err(ToolResult::Error(format!(
                "walkthrough has {} pages; the maximum is {MAX_WALKTHROUGH_STEPS}",
                raw_steps.len()
            )));
        }

        // Provider-owned turns already bind a canonical workspace, including
        // ordinary folders without Git metadata. Keep walkthrough navigation
        // on that same authority even if the visible file changes.
        let root = self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.external_agent.as_ref())
            .map(|state| state.root.clone())
            .or_else(|| self.ai_effective_project_root())
            .map(|root| root.canonicalize().unwrap_or(root));
        let safe_range = self.ai_code_explanation_safe_range_lines();
        let presentation_width = self.ai_code_explanation_presentation_width();
        let presentation_height = self
            .render_cache
            .last_buffer_area
            .map(|area| area.height as usize)
            .filter(|height| *height > 0)
            .or_else(|| (self.viewport_height() > 0).then(|| self.viewport_height()));
        let mut steps = Vec::with_capacity(raw_steps.len());
        let mut snapshots: HashMap<PathBuf, Arc<str>> = HashMap::new();
        // Large sources are shared only during validation, then dropped. Their
        // pages intentionally read the file again when displayed.
        let mut uncacheable_sources: HashMap<PathBuf, String> = HashMap::new();

        for (index, raw) in raw_steps.iter().enumerate() {
            let step_number = index + 1;
            let page_type = raw
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("code");
            if page_type == "concept" {
                let title = required_step_string(raw, "title", step_number)?;
                if title.contains(['\n', '\r']) {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} concept title must be a single line"
                    )));
                }
                if title.chars().count() > MAX_WALKTHROUGH_CONCEPT_TITLE_CHARS {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} concept title exceeds {MAX_WALKTHROUGH_CONCEPT_TITLE_CHARS} characters"
                    )));
                }
                let body = required_step_string(raw, "body", step_number)?;
                if body.len() > MAX_WALKTHROUGH_CONCEPT_BODY_BYTES {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} concept body exceeds {MAX_WALKTHROUGH_CONCEPT_BODY_BYTES} bytes"
                    )));
                }
                let body_rows = concept_body_rows_for_viewport(
                    presentation_width,
                    &body,
                    self.indent_options().tab_width,
                );
                let row_limit = concept_body_row_limit(presentation_height);
                if body_rows > row_limit {
                    let suggested_pages = body_rows.div_ceil(row_limit);
                    return Err(ToolResult::Error(format!(
                        "step {step_number} concept body wraps to {body_rows} rows; the current maximum is {row_limit}. Split it semantically into at least {suggested_pages} focused concept pages rather than truncating or compressing it"
                    )));
                }
                steps.push(CodeExplanationStep::Concept { title, body });
                continue;
            }
            if page_type == "diff" {
                let title = required_step_string(raw, "title", step_number)?;
                if title.contains(['\n', '\r'])
                    || title.chars().count() > MAX_WALKTHROUGH_CONCEPT_TITLE_CHARS
                {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} diff title must be a single line of at most {MAX_WALKTHROUGH_CONCEPT_TITLE_CHARS} characters"
                    )));
                }
                let comment = required_step_string(raw, "comment", step_number)?;
                self.validate_code_explanation_comment(&comment, step_number, presentation_width)?;
                let snapshot_id = required_step_string(raw, "snapshot_id", step_number)?;
                let old = raw
                    .get("old")
                    .map(|reference| {
                        serde_json::from_value::<ChangeRef>(reference.clone()).map_err(|error| {
                            ToolResult::Error(format!(
                                "step {step_number} invalid old diff reference: {error}"
                            ))
                        })
                    })
                    .transpose()?;
                let new = raw
                    .get("new")
                    .map(|reference| {
                        serde_json::from_value::<ChangeRef>(reference.clone()).map_err(|error| {
                            ToolResult::Error(format!(
                                "step {step_number} invalid new diff reference: {error}"
                            ))
                        })
                    })
                    .transpose()?;
                let wrap_width =
                    (self.options.wrap && self.render_cache.last_text_width > 0).then(|| {
                        self.render_cache.last_text_width.saturating_add(
                            self.render_cache
                                .last_chat_area
                                .map_or(0, |area| area.width as usize),
                        )
                    });
                let presentation = self
                    .load_walkthrough_diff_section(&snapshot_id, old, new, |patch| {
                        let line_count = patch.lines().count();
                        line_count <= safe_range
                            && self
                                .code_explanation_source_metrics(patch, 1, line_count, wrap_width)
                                .visual_rows
                                .is_none_or(|rows| rows <= safe_range)
                    })
                    .map_err(|error| ToolResult::Error(format!("step {step_number}: {error}")))?;
                let patch = presentation.patch;
                let line_count = patch.lines().count();
                if line_count > safe_range {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} diff occupies {line_count} lines (maximum {safe_range}); use smaller old/new offset and count slices"
                    )));
                }
                let metrics =
                    self.code_explanation_source_metrics(&patch, 1, line_count, wrap_width);
                if let Some(rows) = metrics.visual_rows.filter(|rows| *rows > safe_range) {
                    return Err(ToolResult::Error(format!(
                        "step {step_number} diff occupies {rows} visual rows after soft wrapping (maximum {safe_range}); use smaller old/new offset and count slices"
                    )));
                }
                steps.push(CodeExplanationStep::Diff {
                    title,
                    old_path: presentation.old_path,
                    new_path: presentation.new_path,
                    patch: Arc::from(patch),
                    focus: presentation.focus,
                    comment,
                });
                continue;
            }
            if page_type != "code" {
                return Err(ToolResult::Error(format!(
                    "step {step_number} has unsupported type {page_type:?}; expected 'concept', 'code', or 'diff'"
                )));
            }
            let path = required_step_string(raw, "path", step_number)?;
            let comment = required_step_string(raw, "comment", step_number)?;
            self.validate_code_explanation_comment(&comment, step_number, presentation_width)?;
            let start_line = required_step_line(raw, "start_line", step_number)?;
            let end_line = raw
                .get("end_line")
                .and_then(serde_json::Value::as_u64)
                .map(|line| line as usize)
                .unwrap_or(start_line);
            if end_line < start_line {
                return Err(ToolResult::Error(format!(
                    "step {step_number} end_line ({end_line}) must be >= start_line ({start_line})"
                )));
            }
            let range_lines = end_line - start_line + 1;
            if range_lines > safe_range {
                return Err(ToolResult::Error(format!(
                    "step {step_number} '{path}:{start_line}-{end_line}' spans {range_lines} physical lines, but the current maximum is {safe_range}; split it into smaller conceptual steps"
                )));
            }

            let root = root
                .as_ref()
                .ok_or_else(|| ToolResult::Error(self.no_project_root_error()))?;
            let supplied_path = Path::new(&path);
            if supplied_path
                .components()
                .any(|component| matches!(component, Component::ParentDir))
            {
                return Err(ToolResult::Error(format!(
                    "step {step_number} path must not contain '..': {path}"
                )));
            }
            let candidate = if supplied_path.is_absolute() {
                supplied_path.to_path_buf()
            } else {
                root.join(supplied_path)
            };
            let absolute_path = candidate.canonicalize().map_err(|error| {
                ToolResult::Error(format!("step {step_number} cannot open '{path}': {error}"))
            })?;
            if !absolute_path.is_file() {
                return Err(ToolResult::Error(format!(
                    "step {step_number} path is not a file: {path}"
                )));
            }
            if !absolute_path.starts_with(root)
                && !self.ai_chat_yolo_mode()
                && self
                    .current_session_approved_root_for(&absolute_path)
                    .is_none()
            {
                return Err(ToolResult::Error(format!(
                    "step {step_number} path is outside the project and has not been approved for this chat: {path}. Use read_file_at_path or list_files with the absolute path to request access, then retry the walkthrough"
                )));
            }
            let wrap_width =
                (self.options.wrap && self.render_cache.last_text_width > 0).then(|| {
                    self.render_cache.last_text_width.saturating_add(
                        self.render_cache
                            .last_chat_area
                            .map_or(0, |area| area.width as usize),
                    )
                });
            if !snapshots.contains_key(&absolute_path)
                && !uncacheable_sources.contains_key(&absolute_path)
            {
                let content = self
                    .capture_code_explanation_source(&absolute_path)
                    .map_err(|error| {
                        ToolResult::Error(format!(
                            "step {step_number} cannot read '{path}': {error}"
                        ))
                    })?;
                if content.len() >= MIN_UNCACHEABLE_WALKTHROUGH_FILE_BYTES {
                    uncacheable_sources.insert(absolute_path.clone(), content);
                } else {
                    snapshots.insert(absolute_path.clone(), Arc::from(content));
                }
            }
            let snapshot = snapshots.get(&absolute_path).cloned();
            let source = snapshot
                .as_deref()
                .or_else(|| uncacheable_sources.get(&absolute_path).map(String::as_str));
            let source = source.expect("validated source must remain available during parsing");
            let metrics =
                self.code_explanation_source_metrics(source, start_line, end_line, wrap_width);
            if start_line > metrics.line_count {
                return Err(ToolResult::Error(format!(
                    "step {step_number} start_line ({start_line}) exceeds '{path}' line count ({})",
                    metrics.line_count
                )));
            }
            let end_line = end_line.min(metrics.line_count);
            if let Some(visual_rows) = metrics.visual_rows {
                if visual_rows > safe_range {
                    let guidance = metrics
                        .line_visual_rows
                        .as_deref()
                        .map(|rows| visual_overflow_guidance(rows, safe_range))
                        .unwrap_or_default();
                    return Err(ToolResult::Error(format!(
                        "step {step_number} '{path}:{start_line}-{end_line}' occupies {visual_rows} visual rows after soft wrapping (maximum {safe_range}).{guidance} Split by concept rather than truncating the explanation arbitrarily."
                    )));
                }
            }

            let path = absolute_path
                .strip_prefix(root)
                .unwrap_or(&absolute_path)
                .to_string_lossy()
                .into_owned();
            steps.push(CodeExplanationStep::Code {
                path,
                absolute_path,
                snapshot,
                start_line,
                end_line,
                comment,
            });
        }
        Ok(steps)
    }

    fn validate_code_explanation_comment(
        &self,
        comment: &str,
        step_number: usize,
        presentation_width: Option<u16>,
    ) -> Result<(), ToolResult> {
        if comment.len() > MAX_WALKTHROUGH_COMMENT_BYTES {
            return Err(ToolResult::Error(format!(
                "step {step_number} comment exceeds {MAX_WALKTHROUGH_COMMENT_BYTES} bytes"
            )));
        }
        let rows =
            comment_rows_for_viewport(presentation_width, comment, self.indent_options().tab_width);
        if rows > MAX_WALKTHROUGH_COMMENT_ROWS {
            return Err(ToolResult::Error(format!(
                "step {step_number} comment wraps to {rows} rows; keep it within {MAX_WALKTHROUGH_COMMENT_ROWS} rows or split the explanation into focused steps"
            )));
        }
        Ok(())
    }

    pub(super) fn ai_code_explanation_presentation_width(&self) -> Option<u16> {
        self.render_cache.last_buffer_area.map(|buffer| {
            buffer.width.saturating_add(
                self.render_cache
                    .last_chat_area
                    .map_or(0, |chat| chat.width),
            )
        })
    }

    pub(super) fn capture_code_explanation_source(&self, path: &Path) -> Result<String, String> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(buffer) = self.buffers.iter().find(|buffer| {
            buffer.file_path().is_some_and(|candidate| {
                PathBuf::from(candidate)
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(candidate))
                    == canonical
            })
        }) {
            return Ok(buffer.rope().to_string());
        }

        const STABLE_READ_ATTEMPTS: usize = 3;
        for _ in 0..STABLE_READ_ATTEMPTS {
            let first = std::fs::read(path).map_err(|error| error.to_string())?;
            let second = std::fs::read(path).map_err(|error| error.to_string())?;
            if first != second {
                continue;
            }
            let (encoding, bom_offset) = crate::buffer::FileEncoding::detect(&second);
            let content = encoding
                .decode(&second, bom_offset)
                .map_err(|error| error.to_string())?;
            return Ok(crate::buffer::normalize_for_buffer(&content).into_owned());
        }

        Err("file changed repeatedly while it was being captured".to_string())
    }

    pub(super) fn code_explanation_source_metrics(
        &self,
        content: &str,
        start_line: usize,
        end_line: usize,
        wrap_width: Option<usize>,
    ) -> CodeExplanationSourceMetrics {
        let lines = content.split('\n').collect::<Vec<_>>();
        let line_count = lines.len().max(1);
        let line_visual_rows = wrap_width.map(|width| {
            (start_line.saturating_sub(1)..end_line.min(line_count))
                .map(|line| {
                    (
                        line + 1,
                        crate::wrap::visual_line_count(
                            lines.get(line).copied().unwrap_or(""),
                            width,
                            self.indent_options().tab_width,
                        ),
                    )
                })
                .collect::<Vec<_>>()
        });
        let visual_rows = line_visual_rows
            .as_ref()
            .map(|rows| rows.iter().map(|(_, count)| count).sum());
        CodeExplanationSourceMetrics {
            line_count,
            visual_rows,
            line_visual_rows,
        }
    }

    pub(super) fn show_current_code_explanation_step(&mut self) -> Result<(), ToolResult> {
        let (step, previous_buffer_id, original_buffer_id) = self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_code_explanation.as_ref())
            .and_then(|pending| {
                pending.steps.get(pending.current).cloned().map(|step| {
                    (
                        step,
                        pending.presentation_buffer_id,
                        pending.original_active_buffer_id,
                    )
                })
            })
            .ok_or_else(|| ToolResult::Error("walkthrough has no current page".to_string()))?;

        self.discard_code_explanation_presentation_buffer(previous_buffer_id, original_buffer_id);
        if let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        {
            pending.presentation_buffer_id = None;
        }

        let highlight = matches!(&step, CodeExplanationStep::Code { .. });
        let (source, syntax_path, display_name, (start_line, end_line)) = match step {
            CodeExplanationStep::Code {
                absolute_path,
                snapshot,
                start_line,
                end_line,
                ..
            } => {
                let source = match snapshot {
                    Some(snapshot) => snapshot,
                    None => Arc::from(
                        self.capture_code_explanation_source(&absolute_path)
                            .map_err(|error| {
                                ToolResult::Error(format!(
                                    "cannot read uncached walkthrough source '{}': {error}",
                                    absolute_path.display()
                                ))
                            })?,
                    ),
                };
                let display_name = absolute_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Code")
                    .to_string();
                (
                    source,
                    absolute_path.to_string_lossy().into_owned(),
                    display_name,
                    (start_line, end_line),
                )
            }
            CodeExplanationStep::Diff { patch, focus, .. } => (
                patch,
                "walkthrough.diff".to_string(),
                "Selected diff".to_string(),
                focus,
            ),
            CodeExplanationStep::Concept { .. } => {
                self.ai_state.active_selection = None;
                return Ok(());
            }
        };
        let mut buffer = crate::buffer::Buffer::new_from_str(&source);
        buffer.set_scratch(true);
        buffer.set_read_only(true);
        buffer.enable_syntax_highlighting_for_path(&syntax_path);
        // Label the snapshot with the source file's name so the tab bar and
        // status line don't show "[No Name]" — without giving it a file path,
        // which would make it an LSP document and a save target.
        buffer.set_display_name(display_name);
        let presentation_buffer_id = buffer.id();
        self.add_buffer(buffer);
        // The virtual snapshot is intentionally not an LSP document or a save target.
        self.lsp.state.needs_lsp_init = false;
        if let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        {
            pending.presentation_buffer_id = Some(presentation_buffer_id);
        }

        let selected = if highlight {
            self.execute_navigation_tool(
                "select_text",
                &json!({
                    "start_line": start_line,
                    "end_line": end_line,
                }),
            )
        } else {
            self.ai_state.active_selection = None;
            ToolResult::Success(String::new())
        };
        if let ToolResult::Error(error) = selected {
            self.discard_code_explanation_presentation_buffer(
                Some(presentation_buffer_id),
                original_buffer_id,
            );
            return Err(ToolResult::Error(error));
        }
        self.position_code_explanation(self.ai_code_explanation_safe_range_lines());
        Ok(())
    }

    /// Center the focused code or change in the unobscured area. Diff excerpts
    /// keep their headers and surrounding source visible whenever the full
    /// excerpt fits. Frontends may supply measured rows above their card.
    pub fn position_code_explanation(&mut self, visible_rows: usize) {
        let Some(step) = self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_code_explanation.as_ref())
            .and_then(|pending| pending.steps.get(pending.current))
        else {
            return;
        };
        let (start_line, end_line) = match step {
            CodeExplanationStep::Code {
                start_line,
                end_line,
                ..
            } => (*start_line, *end_line),
            CodeExplanationStep::Diff { focus, .. } => *focus,
            CodeExplanationStep::Concept { .. } => return,
        };
        let diff = matches!(step, CodeExplanationStep::Diff { .. });
        let start = start_line.saturating_sub(1);
        let width = self.render_cache.last_text_width;
        if self.options.wrap && width > 0 {
            self.ensure_wrap_map(width);
        }
        let visible_rows = visible_rows.max(1).min(self.viewport_height().max(1));
        let (offset, subrow) = if let Some(map) = self.wrap_map().filter(|_| self.options.wrap) {
            let first = map.logical_to_visual(start);
            let height = map.logical_to_visual(end_line).saturating_sub(first);
            let mut top = first.saturating_sub(visible_rows.saturating_sub(height) / 2);
            if diff {
                let total = map.logical_to_visual(self.buffer().line_count());
                top = top.min(total.saturating_sub(visible_rows));
            }
            map.visual_to_logical(top)
        } else {
            let height = end_line.saturating_sub(start);
            let mut top = start.saturating_sub(visible_rows.saturating_sub(height) / 2);
            if diff {
                top = top.min(self.buffer().line_count().saturating_sub(visible_rows));
            }
            (top, 0)
        };
        self.buffer_mut()
            .cursor_mut()
            .set_position(start, crate::unicode::GraphemeCol::ZERO);
        self.viewport.scroll_offset = offset;
        self.viewport.scroll_subrow = subrow;
        if let Some(window) = self
            .window_manager
            .as_mut()
            .and_then(|wm| wm.focused_window_mut())
        {
            window
                .cursor_mut()
                .set_position(start, crate::unicode::GraphemeCol::ZERO);
            window.set_scroll_position(offset, subrow);
        }
        self.preserve_viewport_after_input();
        self.mark_dirty();
    }

    pub(in crate::editor) fn discard_code_explanation_presentation_buffer(
        &mut self,
        buffer_id: Option<crate::buffer::BufferId>,
        fallback_buffer_id: crate::buffer::BufferId,
    ) {
        let Some(buffer_id) = buffer_id else {
            return;
        };
        let Some(index) = self.find_buffer_index_by_id(buffer_id) else {
            return;
        };
        self.buffers.remove(index);
        self.current_buffer_index = self
            .find_buffer_index_by_id(fallback_buffer_id)
            .unwrap_or_else(|| index.min(self.buffers.len().saturating_sub(1)));
        self.lsp.state.needs_lsp_init = self.buffer().file_path().is_some();
        self.mark_dirty();
    }
}

fn visual_overflow_guidance(line_rows: &[(usize, usize)], safe_range: usize) -> String {
    let mut used = 0usize;
    let mut safe_endpoint = None;
    for (line, rows) in line_rows {
        if used.saturating_add(*rows) > safe_range {
            break;
        }
        used = used.saturating_add(*rows);
        safe_endpoint = Some(*line);
    }

    let endpoint = if let Some(line) = safe_endpoint {
        format!(" Suggested safe endpoint from this start: line {line}.")
    } else if let Some((line, rows)) = line_rows.first() {
        format!(" No endpoint from this start fits: line {line} alone occupies {rows} visual rows.")
    } else {
        String::new()
    };

    let mut longest = line_rows
        .iter()
        .copied()
        .filter(|(_, rows)| *rows > 1)
        .collect::<Vec<_>>();
    longest.sort_by_key(|(line, rows)| (std::cmp::Reverse(*rows), *line));
    let longest = longest
        .into_iter()
        .take(3)
        .map(|(line, rows)| format!("{line} ({rows} rows)"))
        .collect::<Vec<_>>();
    let longest = if longest.is_empty() {
        String::new()
    } else {
        format!(" Longest wrapped lines: {}.", longest.join(", "))
    };

    format!("{endpoint}{longest}")
}

fn required_step_string(
    raw: &serde_json::Value,
    field: &str,
    step: usize,
) -> Result<String, ToolResult> {
    raw.get(field)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ToolResult::Error(format!("step {step} requires non-empty '{field}'")))
}

fn required_step_line(
    raw: &serde_json::Value,
    field: &str,
    step: usize,
) -> Result<usize, ToolResult> {
    raw.get(field)
        .and_then(serde_json::Value::as_u64)
        .filter(|line| *line > 0)
        .map(|line| line as usize)
        .ok_or_else(|| ToolResult::Error(format!("step {step} requires '{field}' >= 1")))
}
