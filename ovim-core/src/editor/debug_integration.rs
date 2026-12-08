//! Debug (DAP) integration for the Editor.
//!
//! Provides methods on `Editor` for breakpoint management, debug session
//! lifecycle, and stepping through code. Mirrors `lsp_integration.rs`.

use super::*;
use crate::dap::state::DebugState;
use crate::dap::{DapManager, PendingDebugAction};
use std::path::Path;

/// What `:DebugLogpoint` / `:DebugHitCount` attach to a breakpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakpointExtra {
    Logpoint,
    HitCount,
}

/// How a breakpoint is drawn in the gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakpointMarker {
    Enabled,
    Conditional,
    Disabled,
}

impl Editor {
    /// Returns a reference to the DAP manager.
    pub fn dap_manager(&self) -> &DapManager {
        &self.dap_manager
    }

    /// Returns a mutable reference to the DAP manager.
    pub fn dap_manager_mut(&mut self) -> &mut DapManager {
        &mut self.dap_manager
    }

    /// Returns a reference to the debug state.
    pub fn debug_state(&self) -> &DebugState {
        &self.dap_manager.state
    }

    /// Whether a debug session is currently active.
    pub fn is_debug_active(&self) -> bool {
        self.dap_manager.is_active()
    }

    /// Toggle a breakpoint at the cursor line in the current file.
    /// Returns the updated list of breakpoint lines for that file, or `None`
    /// if the current buffer has no file path.
    pub fn toggle_breakpoint(&mut self) -> Option<Vec<u64>> {
        let file_path = self.buffer().file_path()?.to_string();
        let line = self.buffer().cursor().line() as u64 + 1; // DAP uses 1-based lines
        let path = std::path::PathBuf::from(&file_path);
        let lines = self.dap_manager.state.toggle_breakpoint(&path, line);
        if self.dap_manager.is_active() {
            // A live session must learn about the change immediately.
            self.dap_manager.request_breakpoint_sync();
        }
        self.mark_dirty();
        Some(lines)
    }

    /// Toggles a breakpoint at a 1-based line of `path` (gutter click).
    pub fn toggle_breakpoint_at(&mut self, path: &Path, line: u64) {
        self.dap_manager.state.toggle_breakpoint(path, line);
        self.after_breakpoint_change();
    }

    /// Carries the breakpoints of the current file along with edits to its
    /// text: the edits since the last call are replayed onto their lines.
    /// Edits that cannot be replayed (the file was reloaded) leave them be.
    pub(crate) fn follow_breakpoints_through_edits(&mut self) {
        let now = (self.buffer().id(), self.buffer().version());
        let Some(seen) = self.dap_manager.state.followed_edits.replace(now) else {
            return;
        };
        if seen == now || seen.0 != now.0 {
            return;
        }
        let Some((path, moved)) = self.breakpoint_lines_after_edits(seen.1) else {
            return;
        };
        self.dap_manager
            .state
            .remap_breakpoint_lines(&path, |line| {
                moved.get(&line).copied().unwrap_or(Some(line))
            });
        self.mark_dirty();
    }

    /// Where the breakpoint lines of the current file went (`None`: deleted)
    /// through the edits since buffer `version`.
    fn breakpoint_lines_after_edits(
        &self,
        version: usize,
    ) -> Option<(
        std::path::PathBuf,
        std::collections::HashMap<u64, Option<u64>>,
    )> {
        let buffer = self.buffer();
        let path = std::path::PathBuf::from(buffer.file_path()?);
        let bps = self.dap_manager.state.breakpoints.get(&path)?;
        // Every text edit is in both journals; a mismatch means some edit
        // (or a reload) is missing from the edit log.
        let edits = buffer.edit_log().edits_since(version as u64)?;
        let changes = buffer.line_changes_since(version)?;
        if edits.is_empty() || edits.len() != changes.len() {
            return None;
        }
        let projection = crate::dap::follow::LineProjection::new(buffer.rope(), &edits)?;
        let moved = bps
            .iter()
            .flat_map(|bp| [Some(bp.line), bp.actual_line])
            .flatten()
            .map(|line| {
                let to = projection
                    .line(line.saturating_sub(1) as usize)
                    .map(|l| l as u64 + 1);
                (line, to)
            })
            .collect();
        Some((path, moved))
    }

    /// Get breakpoint lines for the current file (1-based).
    pub fn current_file_breakpoint_lines(&self) -> Vec<u64> {
        let Some(file_path) = self.buffer().file_path() else {
            return Vec::new();
        };
        let path = std::path::PathBuf::from(file_path);
        self.dap_manager.state.breakpoint_lines(&path)
    }

    /// Check if a line (1-based) has a breakpoint in the current file.
    pub fn has_breakpoint_at(&self, line_1based: u64) -> bool {
        let Some(file_path) = self.buffer().file_path() else {
            return false;
        };
        let path = std::path::PathBuf::from(file_path);
        self.dap_manager.state.has_breakpoint(&path, line_1based)
    }

    /// How the breakpoint on a line (1-based) of the current file should be
    /// drawn: `None` when there is none.
    pub fn breakpoint_marker_at(&self, line_1based: u64) -> Option<BreakpointMarker> {
        let file_path = self.buffer().file_path()?;
        self.breakpoint_marker_in(Path::new(file_path), line_1based)
    }

    /// Like [`breakpoint_marker_at`](Self::breakpoint_marker_at) for any file.
    pub fn breakpoint_marker_in(&self, path: &Path, line_1based: u64) -> Option<BreakpointMarker> {
        let bp = self.dap_manager.state.breakpoint_at(path, line_1based)?;
        Some(if !bp.enabled {
            BreakpointMarker::Disabled
        } else if bp.condition.is_some() || bp.log_message.is_some() || bp.hit_condition.is_some() {
            BreakpointMarker::Conditional
        } else {
            BreakpointMarker::Enabled
        })
    }

    /// Takes in what the debug session task has reported since the last tick:
    /// adapter events and the answers to earlier requests. Returns how many
    /// there were.
    pub fn process_dap_events(&mut self) -> usize {
        let mut count = self.dap_manager.process_events();
        for result in self.dap_manager.take_results() {
            self.apply_dap_result(result);
            count += 1;
        }
        if count > 0 {
            self.refresh_debug_inline_values();
            self.mark_dirty();
        }
        count
    }

    /// Hands the queued debug actions to the session task. Never waits for
    /// the adapter.
    pub fn run_pending_debug_actions(&mut self) {
        let notices = self.dap_manager.dispatch();
        if !notices.is_empty() {
            self.mark_dirty();
        }
        for notice in notices {
            self.set_status_message(notice);
        }
    }

    /// Queue Hot Code Replace for a saved file when `debug_auto_reload` is
    /// enabled and an active debug adapter advertises `supportsRedefineClasses`.
    /// Returns `true` if an HCR request was queued.
    pub fn maybe_auto_hcr_for_path(&mut self, path: &Path) -> bool {
        if !self.options.debug_auto_reload
            || !self.dap_manager.is_active()
            || self.dap_manager.supports_redefine_classes() != Some(true)
        {
            return false;
        }
        let is_hot_reloadable = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "java" | "kt" | "kts" | "class"
                )
            });
        if !is_hot_reloadable {
            return false;
        }
        self.dap_manager.queue(PendingDebugAction::RedefineClasses {
            source_files: vec![path.to_string_lossy().into_owned()],
        });
        self.run_pending_debug_actions();
        true
    }

    /// Open a fuzzy picker (`Picker::new_debug_step_in_targets`) listing the
    /// current line's DAP `stepInTargets` so the user can pick a call target
    /// with Enter (`:DebugStepInPicker` / `<Space>dI`).
    pub fn open_debug_step_in_picker(&mut self) -> Result<String, String> {
        if !self.dap_manager.is_active() {
            return Err("No active debug session".to_string());
        }
        if !self.is_debug_stopped() {
            return Err("Not stopped at a breakpoint".to_string());
        }
        if self.dap_manager.supports_step_in_targets() != Some(true) {
            return Err(
                "Active debug adapter does not support Smart Step Into (stepInTargets)".to_string(),
            );
        }
        let targets = self.debug_state().step_in_targets.clone();
        if targets.is_empty() {
            return Err("No step-in targets on the current line".to_string());
        }
        let items: Vec<(String, u64)> = targets
            .into_iter()
            .map(|t| (format!("[{}] {}", t.id, t.label), t.id))
            .collect();
        let count = items.len();
        let (base_dir, _) = self.picker_dirs();
        let picker = crate::editor::picker::Picker::new_debug_step_in_targets(base_dir, items);
        self.set_picker(picker);
        Ok(format!("Pick a step-in target ({count} available)"))
    }

    /// Install a field write watchpoint on the symbol/expression under the
    /// cursor in one keypress (`:DebugWatchpointCursor` / `<Space>dW`).
    pub fn add_watchpoint_at_cursor(&mut self) -> Result<String, String> {
        if !self.dap_manager.is_active() {
            return Err("No active debug session".to_string());
        }
        if self.dap_manager.supports_data_breakpoints() != Some(true) {
            return Err(
                "Active debug adapter does not support field watchpoints (dataBreakpoints)"
                    .to_string(),
            );
        }
        let Some(expr) = self.debug_expression_at_cursor() else {
            self.set_mode(crate::mode::Mode::Command);
            self.set_command_line("DebugWatchpoint ");
            return Ok("Enter field name for watchpoint".to_string());
        };
        let variables_reference = self
            .debug_state()
            .variables
            .iter()
            .find_map(|(&var_ref, vars)| vars.iter().any(|v| v.name == expr).then_some(var_ref));
        self.dap_manager.queue(PendingDebugAction::AddWatchpoint {
            target: expr.clone(),
            access_type: "write".to_string(),
            variables_reference,
            condition: None,
            hit_condition: None,
        });
        self.run_pending_debug_actions();
        Ok(format!("Adding write watchpoint on {expr}..."))
    }

    /// Toggle debug panels visibility. An explicit toggle pins the panel: it
    /// then stays across sessions (breakpoints, watches) until toggled again.
    pub fn toggle_debug_panels(&mut self) {
        let state = &mut self.dap_manager.state;
        state.panels_visible = !state.panels_visible;
        state.panel_pinned = state.panels_visible;
        if !state.panels_visible && self.mode == crate::mode::Mode::DebugPanel {
            self.mode = crate::mode::Mode::Normal;
        }
        self.mark_dirty();
    }

    // ------------------------------------------------------------------
    // The focusable debug panel (`<Space>df`)
    // ------------------------------------------------------------------

    /// Called by the renderer: how many rows are visible and where the view starts.
    pub fn debug_panel_view(&self, height: usize, scroll: usize) {
        let panel = &self.dap_manager.state.panel;
        panel.view_height.set(height);
        panel.scroll.set(scroll);
    }

    /// The panel's rows, top to bottom.
    pub fn debug_panel_rows(&self) -> Vec<crate::dap::panel::PanelRow> {
        crate::dap::panel::rows(&self.dap_manager.state)
    }

    /// Show the panel and give it keyboard focus (`<Space>df`).
    pub fn focus_debug_panel(&mut self) {
        let state = &mut self.dap_manager.state;
        state.panels_visible = true;
        state.panel_pinned = true;
        let rows = crate::dap::panel::rows(state);
        // Start on the selected frame, else the first actionable row.
        state.panel.cursor = rows
            .iter()
            .position(|r| {
                matches!(
                    r.kind,
                    crate::dap::panel::RowKind::Frame { selected: true, .. }
                )
            })
            .or_else(|| rows.iter().position(|r| r.is_actionable()))
            .unwrap_or(0);
        self.mode = crate::mode::Mode::DebugPanel;
        self.mark_dirty();
    }

    /// Moves the panel cursor by `delta` actionable rows.
    pub fn debug_panel_move(&mut self, delta: isize) {
        let rows = self.debug_panel_rows();
        let mut cursor = self
            .dap_manager
            .state
            .panel
            .cursor
            .min(rows.len().saturating_sub(1));
        let step = delta.signum();
        let mut remaining = delta.unsigned_abs();
        while remaining > 0 {
            let mut next = cursor as isize + step;
            // Skip headers and notes.
            while next >= 0 && (next as usize) < rows.len() && !rows[next as usize].is_actionable()
            {
                next += step;
            }
            if next < 0 || next as usize >= rows.len() {
                break;
            }
            cursor = next as usize;
            remaining -= 1;
        }
        self.dap_manager.state.panel.cursor = cursor;
        self.mark_dirty();
    }

    /// Jumps to the first / last actionable row.
    pub fn debug_panel_edge(&mut self, last: bool) {
        let rows = self.debug_panel_rows();
        let found = if last {
            rows.iter().rposition(|r| r.is_actionable())
        } else {
            rows.iter().position(|r| r.is_actionable())
        };
        if let Some(index) = found {
            self.dap_manager.state.panel.cursor = index;
        }
        self.mark_dirty();
    }

    fn debug_panel_current(&self) -> Option<(usize, crate::dap::panel::PanelRow)> {
        let rows = self.debug_panel_rows();
        let index = self
            .dap_manager
            .state
            .panel
            .cursor
            .min(rows.len().checked_sub(1)?);
        rows.get(index).cloned().map(|row| (index, row))
    }

    /// Expands or collapses a variable / watch value; fetches children on demand.
    pub fn toggle_variable_expansion(&mut self, var_ref: u64) {
        if var_ref == 0 {
            return;
        }
        let state = &mut self.dap_manager.state;
        if !state.expanded_refs.remove(&var_ref) {
            state.expanded_refs.insert(var_ref);
            if !state.variables.contains_key(&var_ref) {
                self.dap_manager
                    .queue(crate::dap::PendingDebugAction::FetchVariables { var_ref });
            }
        }
        self.mark_dirty();
    }

    /// Enter / Space / `l` on the current row.
    pub fn debug_panel_activate(&mut self) {
        use crate::dap::panel::RowKind;
        let Some((_, row)) = self.debug_panel_current() else {
            return;
        };
        match row.kind {
            RowKind::Frame { index, .. } => self.select_stack_frame(index),
            RowKind::Variable { var_ref, .. } | RowKind::Watch { var_ref, .. } => {
                self.toggle_variable_expansion(var_ref)
            }
            RowKind::Breakpoint { path, line, .. } => {
                self.open_location(&path, line as usize, 1);
            }
            RowKind::Exception { index, .. } => {
                self.toggle_exception_filter_at(index);
            }
            RowKind::Thread { id, .. } => self.select_debug_thread(id),
            RowKind::FrameworkFramesToggle { .. } => {
                self.dap_manager.state.show_framework_frames =
                    !self.dap_manager.state.show_framework_frames;
            }
            RowKind::Watchpoint { .. } | RowKind::Header | RowKind::Note => {}
        }
        self.mark_dirty();
    }

    /// Inspects another thread: its stack and variables replace the shown ones.
    pub fn select_debug_thread(&mut self, id: u64) {
        let state = &mut self.dap_manager.state;
        if state.is_running || state.stopped_thread == Some(id) {
            return;
        }
        state.stopped_thread = Some(id);
        state.stack_frames.clear();
        state.scopes.clear();
        state.variables.clear();
        state.clear_watch_values();
        self.dap_manager.invalidate_inspection();
        self.dap_manager
            .queue(crate::dap::PendingDebugAction::FetchState);
        self.mark_dirty();
    }

    /// `h` on the current row: collapse it, or move to its parent.
    pub fn debug_panel_collapse(&mut self) {
        use crate::dap::panel::RowKind;
        let Some((_, row)) = self.debug_panel_current() else {
            return;
        };
        match row.kind {
            RowKind::Variable {
                var_ref,
                expanded: true,
            }
            | RowKind::Watch {
                var_ref,
                expanded: true,
                ..
            } => self.toggle_variable_expansion(var_ref),
            _ => {
                if let Some(parent) = row.parent {
                    self.dap_manager.state.panel.cursor = parent;
                }
            }
        }
        self.mark_dirty();
    }

    /// `d` / `x`: delete the breakpoint or watch under the cursor.
    pub fn debug_panel_delete(&mut self) {
        use crate::dap::panel::RowKind;
        let Some((_, row)) = self.debug_panel_current() else {
            return;
        };
        match row.kind {
            RowKind::Breakpoint { path, line, .. } => {
                self.dap_manager.state.remove_breakpoint(&path, line);
                self.after_breakpoint_change();
            }
            RowKind::Watch { index, .. } => {
                self.remove_watch(index);
            }
            RowKind::Watchpoint { index, .. } => {
                self.remove_data_watchpoint_at(index);
            }
            _ => self.set_status_message(
                "Nothing to delete here (breakpoints, watches, and watchpoints only)",
            ),
        }
        self.mark_dirty();
    }

    /// `e` / `t`: enable or disable the breakpoint (or exception filter) under the cursor.
    pub fn debug_panel_toggle_enabled(&mut self) {
        use crate::dap::panel::RowKind;
        let Some((_, row)) = self.debug_panel_current() else {
            return;
        };
        match row.kind {
            RowKind::Breakpoint { path, line, .. } => {
                self.dap_manager
                    .state
                    .toggle_breakpoint_enabled(&path, line);
                self.after_breakpoint_change();
            }
            RowKind::Exception { index, .. } => self.toggle_exception_filter_at(index),
            _ => self.set_status_message("Only breakpoints and exception filters can be disabled"),
        }
        self.mark_dirty();
    }

    /// Widens (`delta > 0`) or narrows the debug panel.
    pub fn debug_panel_resize(&mut self, delta: i16) {
        let panel = &mut self.dap_manager.state.panel;
        panel.width_delta = (panel.width_delta + delta).clamp(-20, 80);
        self.mark_dirty();
    }

    /// `:PanelSize test|debug|console <+N|-N|N|reset>`: widens or narrows
    /// (or heightens, for the console) a bottom/side panel. Returns what to
    /// tell the user.
    pub fn resize_panel(&mut self, panel: &str, amount: &str) -> Result<String, String> {
        let amount = amount.trim();
        let parse = |current: i16| -> Result<i16, String> {
            if amount == "reset" || amount.is_empty() {
                return Ok(0);
            }
            let n: i16 = amount
                .trim_start_matches('+')
                .parse()
                .map_err(|_| format!("Not a number: '{amount}' (use +N, -N or reset)"))?;
            Ok(if amount.starts_with('+') || amount.starts_with('-') {
                current.saturating_add(n)
            } else {
                n
            })
        };
        let message = match panel {
            "test" | "tests" => {
                let delta = parse(self.test_panel().width_delta)?;
                self.set_test_panel_width_delta(i32::from(delta));
                format!("Test panel width offset {}", self.test_panel().width_delta)
            }
            "debug" => {
                let p = &mut self.dap_manager.state.panel;
                p.width_delta = parse(p.width_delta)?.clamp(-20, 80);
                format!("Debug panel width offset {}", p.width_delta)
            }
            "console" | "run" => {
                let c = &mut self.launch.console;
                c.height_delta = parse(c.height_delta)?.clamp(-10, 40);
                format!("Run console height offset {}", c.height_delta)
            }
            other => return Err(format!("Unknown panel '{other}' (test, debug or console)")),
        };
        self.mark_dirty();
        Ok(message)
    }

    /// Tells a live session about changed breakpoints.
    fn after_breakpoint_change(&mut self) {
        if self.dap_manager.is_active() {
            self.dap_manager.request_breakpoint_sync();
        }
        self.mark_dirty();
    }

    // ---- Breakpoint list commands ----

    /// Enables or disables every breakpoint (`:DebugBreakpoints on|off`).
    pub fn set_all_breakpoints_enabled(&mut self, enabled: bool) {
        for bps in self.dap_manager.state.breakpoints.values_mut() {
            for bp in bps {
                bp.enabled = enabled;
            }
        }
        self.after_breakpoint_change();
    }

    /// Removes every breakpoint (`:DebugBreakpoints clear`).
    pub fn clear_all_breakpoints(&mut self) {
        for bps in self.dap_manager.state.breakpoints.values_mut() {
            bps.clear();
        }
        self.after_breakpoint_change();
    }

    // ---- Watch expressions ----

    /// Adds a watch expression (evaluated at the current stop, and at every
    /// later one).
    pub fn add_watch(&mut self, expression: String) {
        let expression = expression.trim().to_string();
        if expression.is_empty()
            || self
                .dap_manager
                .state
                .watches
                .iter()
                .any(|w| w.expression == expression)
        {
            return;
        }
        self.dap_manager
            .state
            .watches
            .push(crate::dap::state::Watch {
                expression,
                result: None,
                type_: None,
                variables_reference: 0,
            });
        if self.is_debug_stopped() {
            self.dap_manager
                .queue(crate::dap::PendingDebugAction::RefreshWatches);
        }
        self.mark_dirty();
    }

    /// Removes the watch at `index`.
    pub fn remove_watch(&mut self, index: usize) {
        let watches = &mut self.dap_manager.state.watches;
        if index < watches.len() {
            watches.remove(index);
        }
        self.mark_dirty();
    }

    // ---- Field / data watchpoints ----

    /// Removes the active field watchpoint at `index` and syncs with the adapter.
    pub fn remove_data_watchpoint_at(&mut self, index: usize) {
        if index < self.dap_manager.state.data_watchpoints.len() {
            let removed = self.dap_manager.state.data_watchpoints.remove(index);
            if self.dap_manager.is_active() {
                self.dap_manager
                    .queue(crate::dap::PendingDebugAction::SyncWatchpoints);
            }
            self.set_status_message(format!("Removed watchpoint on {}", removed.description));
            self.mark_dirty();
        }
    }

    /// Removes a watchpoint matching `target` (by `target`, `description`, or `data_id`).
    pub fn remove_data_watchpoint(&mut self, target: &str) -> bool {
        let before = self.dap_manager.state.data_watchpoints.len();
        self.dap_manager
            .state
            .data_watchpoints
            .retain(|wp| wp.target != target && wp.description != target && wp.data_id != target);
        let removed = self.dap_manager.state.data_watchpoints.len() != before;
        if removed {
            if self.dap_manager.is_active() {
                self.dap_manager
                    .queue(crate::dap::PendingDebugAction::SyncWatchpoints);
            }
            self.mark_dirty();
        }
        removed
    }

    /// Clears all active field watchpoints and syncs with the adapter.
    pub fn clear_data_watchpoints(&mut self) {
        self.dap_manager.state.data_watchpoints.clear();
        if self.dap_manager.is_active() {
            self.dap_manager
                .queue(crate::dap::PendingDebugAction::SyncWatchpoints);
        }
        self.mark_dirty();
    }

    /// Opens or reuses a read-only virtual debug buffer (from standard DAP `source`)
    /// and positions the cursor on the 1-based `line`.
    pub fn open_virtual_debug_source(&mut self, name: &str, content: &str, line_1based: u64) {
        let display_name = format!("[dap] {name}");
        let virtual_path = format!("[dap]/{name}");
        let existing_index = self.buffers.iter().position(|buf| {
            buf.is_scratch()
                && (buf.display_name() == Some(display_name.as_str())
                    || buf.file_path().is_some_and(|p| p.ends_with(&virtual_path)))
        });
        if let Some(index) = existing_index {
            self.switch_to_buffer(index);
            if self.buffer().rope() != content {
                let mut buffer = crate::buffer::Buffer::new_from_str(content);
                buffer.set_scratch(true);
                buffer.set_read_only(true);
                buffer.set_modifiable(false);
                buffer.set_display_name(display_name);
                buffer.set_file_path(virtual_path);
                buffer.set_language_catalog(self.language_catalog.clone());
                self.buffers[index] = buffer;
            }
        } else {
            let mut buffer = crate::buffer::Buffer::new_from_str(content);
            buffer.set_scratch(true);
            buffer.set_read_only(true);
            buffer.set_modifiable(false);
            buffer.set_display_name(display_name);
            buffer.set_file_path(virtual_path);
            self.add_buffer(buffer);
            self.lsp.state.needs_lsp_init = false;
        }
        let line = line_1based.saturating_sub(1) as usize;
        self.buffer_mut()
            .cursor_mut()
            .set_position(line, crate::unicode::GraphemeCol::ZERO);
        self.buffer_mut().validate_cursor_position();
        self.center_cursor_in_viewport();
        self.refresh_debug_inline_values();
        self.mark_dirty();
    }

    // ---- Exception breakpoints ----

    fn toggle_exception_filter_at(&mut self, index: usize) {
        let Some(filter) = self.dap_manager.state.exception_filters.get_mut(index) else {
            return;
        };
        filter.enabled = !filter.enabled;
        let message = format!(
            "Break on {}: {}",
            filter.label,
            if filter.enabled { "on" } else { "off" }
        );
        self.set_status_message(message);
        self.after_breakpoint_change();
    }

    /// `:DebugException [name]` — toggles the exception filter whose id or
    /// label contains `name` (no name: the first filter, e.g. "All exceptions").
    pub fn toggle_exception_filter(&mut self, name: &str) -> Result<(), String> {
        let filters = &self.dap_manager.state.exception_filters;
        if filters.is_empty() {
            return Err(
                "No exception filters yet: the debug adapter offers them once a session has started"
                    .to_string(),
            );
        }
        let needle = name.trim().to_lowercase();
        let index = if needle.is_empty() {
            Some(0)
        } else {
            filters.iter().position(|f| {
                f.id.to_lowercase().contains(&needle) || f.label.to_lowercase().contains(&needle)
            })
        };
        match index {
            Some(index) => {
                self.toggle_exception_filter_at(index);
                Ok(())
            }
            None => Err(format!(
                "No exception filter matches '{name}' (have: {})",
                filters
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// The expression under the cursor for hover-evaluate: the visual
    /// selection, or the identifier with the member chain before it
    /// (`user.address.city` when the cursor is on `city`).
    pub fn debug_expression_at_cursor(&self) -> Option<String> {
        let line = self.buffer().line_text(self.buffer().cursor().line())?;
        let col = self.buffer().cursor().col().0;
        let chars: Vec<char> = line.chars().collect();
        let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let mut at = col.min(chars.len().saturating_sub(1));
        if chars.is_empty() || !is_ident(chars[at]) {
            return None;
        }
        let mut end = at;
        while end + 1 < chars.len() && is_ident(chars[end + 1]) {
            end += 1;
        }
        while at > 0 && is_ident(chars[at - 1]) {
            at -= 1;
        }
        // Extend left over `ident.` pairs (and `this.`).
        let mut start = at;
        while start > 0 && chars[start - 1] == '.' {
            let mut s = start - 1;
            if s == 0 || !is_ident(chars[s - 1]) {
                break;
            }
            while s > 0 && is_ident(chars[s - 1]) {
                s -= 1;
            }
            start = s;
        }
        Some(chars[start..=end].iter().collect())
    }

    /// Select a stack frame by index. Queues fetch of scopes/variables for the new frame
    /// and navigates the editor to the frame's source location.
    pub fn select_stack_frame(&mut self, index: usize) {
        if index < self.dap_manager.state.stack_frames.len() {
            self.dap_manager.state.selected_frame = index;
            self.dap_manager.state.update_execution_position();

            self.show_frame_source(index);

            // Queue scopes + variables refresh for the new frame.
            self.dap_manager
                .queue(crate::dap::PendingDebugAction::SelectFrame { index });
            self.mark_dirty();
        }
    }

    /// Opens the frame's source file (or fetches virtual library/disassembled
    /// source via standard DAP `source` when `sourceReference > 0`) and puts
    /// the cursor on its line.
    pub(super) fn show_frame_source(&mut self, index: usize) {
        let Some(frame) = self.dap_manager.state.stack_frames.get(index).cloned() else {
            return;
        };
        let Some(source) = frame.source.as_ref() else {
            return;
        };
        let line_0based = frame.line.saturating_sub(1) as usize;
        if let Some(path) = source.path.as_deref() {
            if source.source_reference.unwrap_or(0) == 0 || Path::new(path).exists() {
                if self.load_file(path).is_ok() {
                    self.buffer_mut()
                        .cursor_mut()
                        .set_position(line_0based, crate::unicode::GraphemeCol::ZERO);
                    self.buffer_mut().validate_cursor_position();
                    self.refresh_debug_inline_values();
                    return;
                }
            }
        }
        if let Some(source_reference) = source.source_reference.filter(|&r| r > 0) {
            let name = source
                .name
                .clone()
                .unwrap_or_else(|| format!("source-{source_reference}"));
            if let Some((cached_name, content, _mime)) = self
                .dap_manager
                .state
                .virtual_sources
                .get(&source_reference)
                .cloned()
            {
                self.open_virtual_debug_source(&cached_name, &content, frame.line);
            } else {
                self.dap_manager
                    .queue(crate::dap::PendingDebugAction::FetchSource {
                        source_reference,
                        name,
                        line: frame.line,
                    });
            }
        }
    }

    /// Select the next frame up (caller).
    pub fn select_frame_up(&mut self) {
        let current = self.dap_manager.state.selected_frame;
        let max = self.dap_manager.state.stack_frames.len();
        if max > 0 && current + 1 < max {
            self.select_stack_frame(current + 1);
        }
    }

    /// Select the next frame down (callee).
    pub fn select_frame_down(&mut self) {
        let current = self.dap_manager.state.selected_frame;
        if current > 0 {
            self.select_stack_frame(current - 1);
        }
    }

    /// Whether the debugger is stopped (at a breakpoint/step, not running).
    pub fn is_debug_stopped(&self) -> bool {
        self.dap_manager.is_active()
            && !self.dap_manager.state.is_running
            && self.dap_manager.state.stopped_thread.is_some()
    }

    /// Get the selected frame's DAP frame ID (for evaluate context).
    pub fn selected_frame_id(&self) -> Option<u64> {
        self.dap_manager
            .state
            .stack_frames
            .get(self.dap_manager.state.selected_frame)
            .map(|f| f.id)
    }

    /// Toggle a conditional breakpoint — prompts for condition via command line.
    pub fn toggle_conditional_breakpoint(&mut self, condition: String) {
        let Some(file_path) = self.buffer().file_path().map(|s| s.to_string()) else {
            return;
        };
        let line = self.buffer().cursor().line() as u64 + 1;
        let path = std::path::PathBuf::from(&file_path);
        self.dap_manager
            .state
            .set_breakpoint_condition(&path, line, Some(condition));
        self.mark_dirty();
    }

    /// `:DebugLogpoint <message>` / `:DebugHitCount <n>`: attaches a log
    /// message or a hit condition to the breakpoint at the cursor (creating
    /// it); an empty value removes it. Returns what to tell the user.
    pub fn set_cursor_breakpoint_extra(&mut self, kind: BreakpointExtra, value: &str) -> String {
        let Some(file_path) = self.buffer().file_path().map(|s| s.to_string()) else {
            return "Save the buffer to a file first".to_string();
        };
        let line = self.buffer().cursor().line() as u64 + 1;
        let path = std::path::PathBuf::from(&file_path);
        let value = Some(value.trim().to_string()).filter(|v| !v.is_empty());
        let supported = match kind {
            BreakpointExtra::Logpoint => self.dap_manager.supports_log_points(),
            BreakpointExtra::HitCount => self.dap_manager.supports_hit_conditions(),
        };
        let state = &mut self.dap_manager.state;
        let removed = value.is_none();
        match kind {
            BreakpointExtra::Logpoint => state.set_breakpoint_log_message(&path, line, value),
            BreakpointExtra::HitCount => state.set_breakpoint_hit_condition(&path, line, value),
        }
        self.after_breakpoint_change();
        let what = match kind {
            BreakpointExtra::Logpoint => "Logpoint",
            BreakpointExtra::HitCount => "Hit count",
        };
        match (removed, supported) {
            (true, _) => format!("{what} removed"),
            (false, Some(false)) => format!(
                "{what} set, but the running debug adapter does not support it (the breakpoint is not set until it does)"
            ),
            (false, _) => format!("{what} set at line {line}"),
        }
    }

    /// The 1-based execution line when the debuggee is stopped in the file of
    /// the buffer being shown (the marker belongs to that buffer only).
    pub fn execution_line_in_current_buffer(&self) -> Option<u64> {
        let (file, line) = self.execution_position()?;
        let current_str = self.buffer().file_path()?;
        let current = Path::new(current_str);
        crate::dap::same_debug_path(file, current).then_some(line)
    }

    /// Returns the current execution file and line (1-based), if any.
    pub fn execution_position(&self) -> Option<(&Path, u64)> {
        let file = self.dap_manager.state.execution_file.as_deref()?;
        let line = self.dap_manager.state.execution_line?;
        Some((file, line))
    }

    /// Recomputes end-of-line inline debug value decorations (`DecorationSource::DebugValue`)
    /// for the active buffer from the currently selected stack frame's variables.
    ///
    /// Clears all `DebugValue` decorations when `debug_inline_values` is disabled,
    /// the debugger is not stopped, or the active buffer is not the stopped file.
    pub fn refresh_debug_inline_values(&mut self) {
        use crate::editor::decoration::{
            Decoration, DecorationPlacement, DecorationSource, DecorationStyle,
        };
        use std::collections::{HashMap, HashSet};

        let rope = self.buffer().rope().clone();
        let version = self.buffer().version() as u64;

        let exec_line_1based = if self.options.debug_inline_values && self.is_debug_stopped() {
            self.execution_line_in_current_buffer()
        } else {
            None
        };

        let Some(exec_line_1based) = exec_line_1based else {
            self.decorations
                .replace_source(DecorationSource::DebugValue, Vec::new(), &rope);
            return;
        };

        // Gather variables from the selected frame's scopes (first scope wins on name clash),
        // plus shallow fields of `this` and any already-fetched object locals.
        let mut vars_by_name: HashMap<String, String> = HashMap::new();
        let mut this_fields: HashMap<String, String> = HashMap::new();
        let mut object_fields: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut return_value: Option<String> = None;
        for scope in &self.dap_manager.state.scopes {
            if let Some(vars) = self
                .dap_manager
                .state
                .variables
                .get(&scope.variables_reference)
            {
                for var in vars {
                    if var.name == "<return value>" {
                        if return_value.is_none() {
                            return_value = Some(var.value.clone());
                        }
                        continue;
                    }
                    if var.name.starts_with('<') {
                        continue;
                    }
                    if var.variables_reference > 0 {
                        if let Some(children) = self
                            .dap_manager
                            .state
                            .variables
                            .get(&var.variables_reference)
                        {
                            let entry = object_fields.entry(var.name.clone()).or_default();
                            for child in children {
                                if child.name.starts_with('<') || child.name.is_empty() {
                                    continue;
                                }
                                entry
                                    .entry(child.name.clone())
                                    .or_insert_with(|| child.value.clone());
                                if var.name == "this" {
                                    this_fields
                                        .entry(child.name.clone())
                                        .or_insert_with(|| child.value.clone());
                                }
                            }
                        }
                    }
                    if var.name == "this" {
                        continue;
                    }
                    vars_by_name
                        .entry(var.name.clone())
                        .or_insert_with(|| var.value.clone());
                }
            }
        }

        if vars_by_name.is_empty() && this_fields.is_empty() && return_value.is_none() {
            self.decorations
                .replace_source(DecorationSource::DebugValue, Vec::new(), &rope);
            return;
        }

        let total_lines = rope.len_lines();
        let exec_line =
            (exec_line_1based.saturating_sub(1) as usize).min(total_lines.saturating_sub(1));
        let scope_start = self
            .enclosing_function_start_line(exec_line)
            .or_else(|| {
                let lines: Vec<String> = (exec_line.saturating_sub(80)..=exec_line)
                    .map(|line_idx| rope.line(line_idx).to_string())
                    .collect();
                enclosing_block_start(&lines).map(|offset| exec_line.saturating_sub(80) + offset)
            })
            .unwrap_or(0);
        let start_line = exec_line.saturating_sub(80).max(scope_start);
        let style = DecorationStyle::new(crate::color::Color::Gray).with_italic();

        let mut decorations = Vec::new();
        for line_idx in start_line..=exec_line {
            let line_text = rope.line(line_idx).to_string();
            let trimmed = line_text.trim_start();
            let is_comment = trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || trimmed.starts_with('*')
                || trimmed.starts_with('#');

            let mut entries: Vec<String> = Vec::new();
            if line_idx == exec_line {
                if let Some(ref ret) = return_value {
                    entries.push(format!("↩ {}", truncate_inline_debug_value(ret, 40)));
                }
            }

            if !is_comment && (!vars_by_name.is_empty() || !this_fields.is_empty()) {
                let mut seen: HashSet<&str> = HashSet::new();
                for reference in extract_line_references(&line_text) {
                    if !seen.insert(reference) {
                        continue;
                    }
                    let resolved = if let Some((owner, field)) = reference.split_once('.') {
                        object_fields
                            .get(owner)
                            .and_then(|fields| fields.get(field))
                            .map(|val| (reference, val))
                            .or_else(|| {
                                (owner != "this")
                                    .then(|| vars_by_name.get(owner).map(|val| (owner, val)))
                                    .flatten()
                                    .filter(|(label, _)| seen.insert(label))
                            })
                    } else {
                        vars_by_name
                            .get(reference)
                            .or_else(|| this_fields.get(reference))
                            .map(|val| (reference, val))
                    };
                    if let Some((label, val)) = resolved {
                        entries.push(format!(
                            "{label} = {}",
                            truncate_inline_debug_value(val, 36)
                        ));
                        if entries.len() >= 4 {
                            break;
                        }
                    }
                }
            }

            if entries.is_empty() {
                continue;
            }

            let mut text = format!("  // {}", entries.join(", "));
            if text.chars().count() > 96 {
                text = format!("{}…", text.chars().take(95).collect::<String>());
            }
            decorations.push(Decoration {
                placement: DecorationPlacement::EndOfLine {
                    char_offset: rope.line_to_char(line_idx),
                },
                source: DecorationSource::DebugValue,
                display_width: crate::display::display_width(&text, 1),
                text,
                style: style.clone(),
                // Beat CodeLens (10) in TUI while staying behind diagnostics (0..=3).
                priority: 5,
                source_version: version,
            });
        }

        self.decorations
            .replace_source(DecorationSource::DebugValue, decorations, &rope);
    }
}

impl Editor {
    /// 0-based first line of the innermost function, method or constructor
    /// in the outline that contains 0-based `line`.
    fn enclosing_function_start_line(&self, line: usize) -> Option<usize> {
        super::outline::enclosing_path(self.outline_symbols(), line)
            .into_iter()
            .rev()
            .find(|symbol| matches!(symbol.kind.as_str(), "method" | "function" | "constructor"))
            .map(|symbol| symbol.start_line.saturating_sub(1))
    }
}

/// Index of the line that opens the function body around the last line of
/// `lines`, found by matching braces upwards. Blocks of control statements
/// (`for`, `if`, lambdas) are skipped, because they share the locals of the
/// function around them. `None` when no opening brace is found, as in Python.
fn enclosing_block_start(lines: &[String]) -> Option<usize> {
    let mut closed_blocks = 0usize;
    for (line_idx, line) in lines.iter().enumerate().rev().skip(1) {
        for brace in code_braces(line).into_iter().rev() {
            if brace == b'}' {
                closed_blocks += 1;
                continue;
            }
            if closed_blocks > 0 {
                closed_blocks -= 1;
                continue;
            }
            // An opening brace on a line of its own belongs to the header above.
            let header_idx = if line.trim() == "{" {
                lines[..line_idx]
                    .iter()
                    .rposition(|above| !above.trim().is_empty())
                    .unwrap_or(line_idx)
            } else {
                line_idx
            };
            if !is_control_block_header(&lines[header_idx]) {
                return Some(header_idx);
            }
        }
    }
    None
}

/// The `{` and `}` of `line` that are code: outside string literals and
/// before a `//` comment.
fn code_braces(line: &str) -> Vec<u8> {
    let bytes = line.as_bytes();
    let mut braces = Vec::new();
    let mut in_string: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(quote) = in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                in_string = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_string = Some(b);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
        } else if b == b'{' || b == b'}' {
            braces.push(b);
        }
        i += 1;
    }
    braces
}

fn is_control_block_header(line: &str) -> bool {
    let header = line.trim_start().trim_start_matches('}').trim_start();
    let first_word = header
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    matches!(
        first_word,
        "for"
            | "while"
            | "if"
            | "else"
            | "do"
            | "try"
            | "catch"
            | "finally"
            | "switch"
            | "synchronized"
            | "match"
            | "loop"
            | "when"
            | "unsafe"
    ) || header.contains("->")
        || header.contains("=>")
}

fn truncate_inline_debug_value(val: &str, max_chars: usize) -> String {
    let single_line: String = val
        .chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        format!(
            "{}…",
            single_line
                .chars()
                .take(max_chars.saturating_sub(1))
                .collect::<String>()
        )
    }
}

/// Extracts variable and `owner.field` references on a source line, skipping
/// string literals, line comments, dot-prefixed bare member names, and direct
/// method call names (`foo(...)`).
fn extract_line_references(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut refs = Vec::new();
    let mut i = 0;
    let mut in_string: Option<u8> = None;
    let is_ident_start = |b: u8| b.is_ascii_alphabetic() || b == b'_' || b == b'$';
    let is_ident_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(quote) = in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                in_string = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_string = Some(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_cont(bytes[i]) {
                i += 1;
            }
            // Skip bare member names after `.` (handled via `owner.field` below).
            if start > 0 && bytes[start - 1] == b'.' {
                continue;
            }
            // Capture `owner.field` (e.g. `this.factor`, `user.name`) when not a method call.
            if i + 1 < bytes.len() && bytes[i] == b'.' && is_ident_start(bytes[i + 1]) {
                let mut field_end = i + 2;
                while field_end < bytes.len() && is_ident_cont(bytes[field_end]) {
                    field_end += 1;
                }
                let mut after = field_end;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if bytes.get(after) != Some(&b'(') {
                    refs.push(&line[start..field_end]);
                    i = field_end;
                    continue;
                }
            }
            // Skip direct function/method call names like `add(a, b)`.
            let mut after = i;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if bytes.get(after) == Some(&b'(') {
                continue;
            }
            refs.push(&line[start..i]);
        } else {
            i += 1;
        }
    }
    refs
}
