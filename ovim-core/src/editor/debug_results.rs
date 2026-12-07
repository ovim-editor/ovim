//! What the debug session task found out, applied to the editor.
//!
//! Requests to the adapter run on the session task (see `dap::session`); the
//! tick polls their answers and lands here. Answers that were asked for about
//! an earlier stop are dropped: the debuggee has moved on since.

use super::*;
use crate::dap::session::{DapResult, ResumeKind};

impl Editor {
    pub(super) fn apply_dap_result(&mut self, result: DapResult) {
        match result {
            DapResult::StartFailed(message) => self.launch_debug_failed(message),
            DapResult::Configured { batches, failure } => {
                self.dap_manager.apply_breakpoint_outcomes(batches);
                match failure {
                    None => self.launch_debug_started(),
                    Some(message) => self.launch_debug_failed(message),
                }
            }
            DapResult::BreakpointsSynced { batches } => {
                self.dap_manager.apply_breakpoint_outcomes(batches);
            }
            DapResult::Resumed { kind, epoch, error } => {
                if let Some(error) = error {
                    if kind == ResumeKind::Continue && self.dap_manager.is_current(epoch) {
                        self.dap_manager.state.is_running = false;
                    }
                    self.set_status_message(format!("{}: {error}", kind.failure_text()));
                }
            }
            DapResult::Frames { epoch, frames } => {
                if !self.dap_manager.is_current(epoch) {
                    return;
                }
                let state = &mut self.dap_manager.state;
                state.stack_frames = frames;
                state.selected_frame = 0;
                state.update_execution_position();
                // Show where the debuggee stopped, even in a file that is not open.
                self.show_frame_source(0);
            }
            DapResult::Exception { epoch, summary } => {
                if !self.dap_manager.is_current(epoch) {
                    return;
                }
                // The stop event's own description is the fallback.
                let summary = summary.or_else(|| self.dap_manager.state.exception.clone());
                if let Some(summary) = summary {
                    self.set_status_message(format!("Exception: {summary}"));
                    self.dap_manager
                        .log_console(format!("Stopped on exception: {summary}"));
                    self.dap_manager.state.exception = Some(summary);
                }
            }
            DapResult::Threads {
                epoch,
                threads,
                deadlocks,
            } => {
                if self.dap_manager.is_current(epoch) {
                    let newly_deadlocked =
                        !deadlocks.is_empty() && self.dap_manager.state.deadlocks != deadlocks;
                    self.dap_manager.state.threads = threads;
                    self.dap_manager.state.deadlocks = deadlocks;
                    if newly_deadlocked {
                        if let Some(first) = self.dap_manager.state.deadlocks.first() {
                            let warning = format!("DEADLOCK DETECTED: {}", first.description);
                            self.dap_manager.log_console(warning.clone());
                            self.set_status_message(warning);
                        }
                    }
                }
            }
            DapResult::StepInTargets {
                epoch,
                frame_id,
                targets,
            } => {
                if self.dap_manager.is_current(epoch) && self.selected_frame_id() == Some(frame_id)
                {
                    self.dap_manager.state.step_in_targets = targets;
                }
            }
            DapResult::SourceLoaded {
                epoch,
                source_reference,
                name,
                line,
                result,
            } => {
                if !self.dap_manager.is_current(epoch) {
                    return;
                }
                match result {
                    Ok(source) => {
                        self.dap_manager.state.virtual_sources.insert(
                            source_reference,
                            (
                                name.clone(),
                                source.content.clone(),
                                source.mime_type.clone(),
                            ),
                        );
                        self.open_virtual_debug_source(&name, &source.content, line);
                    }
                    Err(e) => {
                        self.set_status_message(format!("Failed to load source '{name}': {e}"));
                    }
                }
            }
            DapResult::WatchpointAdded {
                target,
                access_type,
                condition,
                hit_condition,
                result,
            } => match result {
                Ok((info, verified_bps)) => {
                    if let Some(data_id) = info.data_id {
                        let description = if info.description.is_empty() {
                            target.clone()
                        } else {
                            info.description
                        };
                        let wps = &mut self.dap_manager.state.data_watchpoints;
                        wps.retain(|wp| wp.data_id != data_id);
                        wps.push(crate::dap::state::DataWatchpointState {
                            data_id,
                            target,
                            description: description.clone(),
                            access_type: access_type.clone(),
                            condition,
                            hit_condition,
                            verified: true,
                        });
                        for (wp, reply) in wps.iter_mut().zip(verified_bps.iter()) {
                            wp.verified = reply.verified;
                        }
                        self.dap_manager.state.panels_visible = true;
                        let msg = format!("Watchpoint set on {description} ({access_type})");
                        self.dap_manager.log_console(msg.clone());
                        self.set_status_message(msg);
                        self.mark_dirty();
                    }
                }
                Err(e) => {
                    self.set_status_message(format!("Watchpoint failed: {e}"));
                }
            },
            DapResult::WatchpointsSynced { result } => match result {
                Ok(verified_bps) => {
                    for (wp, reply) in self
                        .dap_manager
                        .state
                        .data_watchpoints
                        .iter_mut()
                        .zip(verified_bps.iter())
                    {
                        wp.verified = reply.verified;
                    }
                    self.mark_dirty();
                }
                Err(e) => {
                    self.set_status_message(format!("Watchpoint sync failed: {e}"));
                }
            },
            DapResult::Scopes {
                epoch,
                frame_id,
                scopes,
            } => {
                if self.dap_manager.is_current(epoch) && self.selected_frame_id() == Some(frame_id)
                {
                    self.dap_manager.state.scopes = scopes;
                }
            }
            DapResult::Variables {
                epoch,
                reference,
                variables,
            } => {
                if self.dap_manager.is_current(epoch) {
                    self.dap_manager
                        .state
                        .variables
                        .insert(reference, variables);
                }
            }
            DapResult::Watch {
                epoch,
                frame_id,
                expression,
                result,
            } => {
                if !self.dap_manager.is_current(epoch) || self.selected_frame_id() != frame_id {
                    return;
                }
                let Some(watch) = self
                    .dap_manager
                    .state
                    .watches
                    .iter_mut()
                    .find(|w| w.expression == expression)
                else {
                    return;
                };
                match result {
                    Ok((value, type_, var_ref)) => {
                        watch.result = Some(Ok(value));
                        watch.type_ = type_;
                        watch.variables_reference = var_ref;
                    }
                    Err(e) => {
                        watch.result = Some(Err(e));
                        watch.type_ = None;
                        watch.variables_reference = 0;
                    }
                }
            }
            DapResult::Evaluated { expression, result } => match result {
                Ok((value, _type, _var_ref)) => {
                    self.set_status_message(format!("{expression} = {value}"));
                }
                Err(e) => self.set_status_message(format!("Eval error: {e}")),
            },
            DapResult::Hover { expression, result } => match result {
                Ok(text) => self.set_hover_info(text),
                Err(e) => self.set_status_message(format!("{expression}: {e}")),
            },
            DapResult::VariableSet {
                epoch,
                variables_reference,
                name,
                result,
            } => match result {
                Ok(updated) => {
                    if self.dap_manager.is_current(epoch) {
                        if let Some(vars) = self
                            .dap_manager
                            .state
                            .variables
                            .get_mut(&variables_reference)
                        {
                            if let Some(var) = vars.iter_mut().find(|v| v.name == name) {
                                var.value = updated.value.clone();
                                if updated.type_.is_some() {
                                    var.type_ = updated.type_.clone();
                                }
                                var.variables_reference = updated.variables_reference;
                            }
                        }
                        self.dap_manager
                            .queue(crate::dap::PendingDebugAction::RefreshWatches);
                    }
                    self.set_status_message(format!("{name} = {}", updated.value));
                    self.mark_dirty();
                }
                Err(e) => self.set_status_message(format!("Set variable '{name}' failed: {e}")),
            },
            DapResult::ClassesRedefined { result } => match result {
                Ok(outcome) => {
                    let mut message = outcome.message.unwrap_or_else(|| {
                        if outcome.reloaded_classes.is_empty() {
                            "Hot Code Replace: no modified classes found".to_string()
                        } else {
                            format!(
                                "Hot Code Replace reloaded {} class(es)",
                                outcome.reloaded_classes.len()
                            )
                        }
                    });
                    if outcome.active_frame_obsolete
                        && self.dap_manager.supports_restart_frame() == Some(true)
                        && !message.contains("restartFrame")
                        && !message.contains("DebugRestartFrame")
                    {
                        message.push_str(
                            " (active frame obsolete — run :DebugRestartFrame to re-enter)",
                        );
                    }
                    self.dap_manager.log_console(message.clone());
                    self.set_status_message(message);
                    self.mark_dirty();
                }
                Err(e) => {
                    let message = format!("Hot Code Replace failed: {e}");
                    self.dap_manager.log_console(message.clone());
                    self.set_status_message(message);
                }
            },
            DapResult::Paused { epoch, error } => {
                if let Some(error) = error {
                    if self.dap_manager.is_current(epoch) {
                        self.set_status_message(format!("Debug pause failed: {error}"));
                    }
                }
            }
            DapResult::FrameRestarted { epoch, error } => {
                if let Some(error) = error {
                    if self.dap_manager.is_current(epoch) {
                        self.set_status_message(format!("Drop frame failed: {error}"));
                    }
                } else if self.dap_manager.is_current(epoch) {
                    self.set_status_message("Frame restarted (re-entering method)");
                }
            }
        }
    }
}
