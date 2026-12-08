//! The task that talks to a debug adapter.
//!
//! An adapter answers when it likes, and a hung one only after the client's
//! 30 second timeout, so no request runs on the editor's tick. The tick hands
//! a [`DapCommand`] to a [`SessionHandle`], carries on, and finds the answer
//! as a [`DapResult`] the next time it polls. The task runs one command at a
//! time (the order they were sent in), but Stop preempts whatever it is
//! waiting for.
//!
//! Everything the task reports is tagged with the generation of its session,
//! so late output of an adapter that has since been replaced is recognised and
//! dropped instead of leaking into the new session.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

use super::client::{AdapterKiller, DebugAdapterClient};
use super::types::*;
use super::DapEvent;

/// The breakpoints of one file, as they were when the request was built.
#[derive(Debug, Clone)]
pub struct BreakpointBatch {
    pub path: PathBuf,
    /// The requested line of each breakpoint sent, in the order sent: the
    /// adapter answers in that order.
    pub sent: Vec<u64>,
    /// Requested lines left out because the adapter cannot honour what they
    /// carry (a logpoint or hit count).
    pub skipped: Vec<u64>,
    pub breakpoints: Vec<DapSourceBreakpoint>,
}

/// A [`BreakpointBatch`] and the adapter's answer to it.
#[derive(Debug)]
pub struct BatchOutcome {
    pub batch: BreakpointBatch,
    pub reply: Result<Vec<DapBreakpoint>, String>,
}

/// What stepping and continuing ask the adapter for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeKind {
    Continue,
    StepOver,
    StepIn,
    StepInTarget(u64),
    StepOut,
    StepBack,
    ReverseContinue,
}

impl ResumeKind {
    /// How a failed request is described to the user.
    pub fn failure_text(self) -> &'static str {
        match self {
            Self::Continue => "Debug continue failed",
            Self::StepOver => "Debug step failed",
            Self::StepIn | Self::StepInTarget(_) => "Debug step in failed",
            Self::StepOut => "Debug step out failed",
            Self::StepBack => "Debug step back failed",
            Self::ReverseContinue => "Debug reverse continue failed",
        }
    }
}

/// What to load when the debuggee stops: stack, exception, threads, the top
/// frame's variables and the watches.
#[derive(Debug, Clone)]
pub struct StateFetch {
    pub epoch: u64,
    pub thread_id: u64,
    /// The thread to ask `exceptionInfo` about (the stop was an exception).
    pub exception_thread: Option<u64>,
    /// Variable references the user has expanded.
    pub expanded: Vec<u64>,
    pub watches: Vec<String>,
    /// Whether to also query standard DAP `stepInTargets` for the top frame.
    pub fetch_step_in_targets: bool,
}

/// A request for the session task. Built on the tick from the editor's state
/// at that moment; `epoch`s say which view of the debuggee the answer is for.
/// Reply channel for synchronous DAP `evaluate` calls (value, optional type, variablesReference).
pub(super) type EvaluateSyncReply =
    std::sync::mpsc::SyncSender<Result<(String, Option<String>, u64), String>>;

#[derive(Debug)]
pub enum DapCommand {
    /// `attach`, every file's breakpoints, the exception filters and
    /// `configurationDone`.
    Configure {
        attach: Value,
        batches: Vec<BreakpointBatch>,
        exception_filters: Option<Vec<String>>,
    },
    SyncBreakpoints {
        batches: Vec<BreakpointBatch>,
        exception_filters: Option<Vec<String>>,
    },
    Resume {
        kind: ResumeKind,
        thread_id: u64,
        epoch: u64,
    },
    /// Standard DAP `pause`: suspend a running debuggee thread.
    Pause {
        thread_id: u64,
        epoch: u64,
    },
    /// Standard DAP `restartFrame` (Drop Frame): unwind and re-enter a frame.
    RestartFrame {
        frame_id: u64,
        epoch: u64,
    },
    FetchState(StateFetch),
    SelectFrame {
        epoch: u64,
        frame_id: u64,
        watches: Vec<String>,
    },
    RefreshWatches {
        epoch: u64,
        frame_id: Option<u64>,
        watches: Vec<String>,
    },
    FetchVariables {
        epoch: u64,
        reference: u64,
    },
    Evaluate {
        expression: String,
        frame_id: Option<u64>,
    },
    /// Evaluate for the hover popup, with the value's children.
    Hover {
        expression: String,
        frame_id: Option<u64>,
    },
    /// Mutate a variable via standard DAP `setVariable`.
    SetVariable {
        epoch: u64,
        variables_reference: u64,
        name: String,
        value: String,
    },
    /// Reload modified classes via capability-gated `redefineClasses`.
    RedefineClasses {
        source_files: Vec<String>,
    },
    /// Synchronous evaluation with direct reply channel (used by AI debug tools).
    EvaluateSync {
        expression: String,
        frame_id: Option<u64>,
        reply: EvaluateSyncReply,
    },
    /// Synchronous `setVariable` with direct reply channel (used by AI debug tools).
    SetVariableSync {
        variables_reference: u64,
        name: String,
        value: String,
        reply: std::sync::mpsc::SyncSender<Result<DapSetVariableResult, String>>,
    },
    /// Synchronous Hot Code Replace with direct reply channel (used by AI debug tools).
    RedefineClassesSync {
        source_files: Vec<String>,
        reply: std::sync::mpsc::SyncSender<Result<DapRedefineClassesResult, String>>,
    },
    /// Synchronous `restartFrame` with direct reply channel (used by AI debug tools).
    RestartFrameSync {
        frame_id: u64,
        reply: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    /// Synchronous `executionTrace` query/scrub (`list` | `goto` | `clear` | `summary`).
    ExecutionTraceSync {
        action: String,
        index: Option<usize>,
        limit: Option<usize>,
        reply: std::sync::mpsc::SyncSender<Result<serde_json::Value, String>>,
    },
    /// Synchronous `runtimeInfo` query (loaded classes, thread contention, deadlocks).
    RuntimeInfoSync {
        prefix: Option<String>,
        limit: Option<usize>,
        include_threads: bool,
        reply: std::sync::mpsc::SyncSender<Result<serde_json::Value, String>>,
    },
    /// Run to cursor: set temporary breakpoint at `path:line` alongside existing
    /// breakpoints for that file, then continue.
    RunToCursor {
        path: PathBuf,
        breakpoints: Vec<DapSourceBreakpoint>,
        thread_id: u64,
        epoch: u64,
    },
    /// Fetch virtual source content via standard DAP `source`.
    FetchSource {
        epoch: u64,
        source_reference: u64,
        name: String,
        line: u64,
    },
    /// Query `dataBreakpointInfo` and apply updated `setDataBreakpoints`.
    AddWatchpoint {
        target: String,
        access_type: String,
        variables_reference: Option<u64>,
        frame_id: Option<u64>,
        condition: Option<String>,
        hit_condition: Option<String>,
        existing: Vec<DapDataBreakpoint>,
    },
    /// Push the full list of active watchpoints via `setDataBreakpoints`.
    SyncWatchpoints {
        watchpoints: Vec<DapDataBreakpoint>,
    },
    /// Synchronous watchpoint add (used by AI debug tools).
    AddWatchpointSync {
        target: String,
        access_type: String,
        variables_reference: Option<u64>,
        frame_id: Option<u64>,
        condition: Option<String>,
        hit_condition: Option<String>,
        existing: Vec<DapDataBreakpoint>,
        reply: std::sync::mpsc::SyncSender<
            Result<(DapDataBreakpointInfo, Vec<DapBreakpoint>), String>,
        >,
    },
    /// Synchronous watchpoint sync (used by AI debug tools).
    SyncWatchpointsSync {
        watchpoints: Vec<DapDataBreakpoint>,
        reply: std::sync::mpsc::SyncSender<Result<Vec<DapBreakpoint>, String>>,
    },
}

/// The answer to a [`DapCommand`], or part of it: loading a stop reports each
/// piece as it arrives so the editor can show the stack before the variables.
#[derive(Debug)]
pub enum DapResult {
    /// The adapter could not be started or initialized.
    StartFailed(String),
    Configured {
        batches: Vec<BatchOutcome>,
        /// What went wrong, if the session could not be configured.
        failure: Option<String>,
    },
    BreakpointsSynced {
        batches: Vec<BatchOutcome>,
    },
    Resumed {
        kind: ResumeKind,
        epoch: u64,
        error: Option<String>,
    },
    Frames {
        epoch: u64,
        frames: Vec<DapStackFrame>,
    },
    Exception {
        epoch: u64,
        /// `Type: message`; `None` when the adapter would not say.
        summary: Option<String>,
    },
    Threads {
        epoch: u64,
        threads: Vec<DapThread>,
        deadlocks: Vec<DapThreadDeadlock>,
    },
    StepInTargets {
        epoch: u64,
        frame_id: u64,
        targets: Vec<DapStepInTarget>,
    },
    SourceLoaded {
        epoch: u64,
        source_reference: u64,
        name: String,
        line: u64,
        result: Result<DapSourceContent, String>,
    },
    WatchpointAdded {
        target: String,
        access_type: String,
        condition: Option<String>,
        hit_condition: Option<String>,
        result: Result<(DapDataBreakpointInfo, Vec<DapBreakpoint>), String>,
    },
    WatchpointsSynced {
        result: Result<Vec<DapBreakpoint>, String>,
    },
    Scopes {
        epoch: u64,
        frame_id: u64,
        scopes: Vec<DapScope>,
    },
    Variables {
        epoch: u64,
        reference: u64,
        variables: Vec<DapVariable>,
    },
    Watch {
        epoch: u64,
        frame_id: Option<u64>,
        expression: String,
        /// `(value, type, variablesReference)`.
        result: Result<(String, Option<String>, u64), String>,
    },
    Evaluated {
        expression: String,
        result: Result<(String, Option<String>, u64), String>,
    },
    Hover {
        expression: String,
        result: Result<String, String>,
    },
    VariableSet {
        epoch: u64,
        variables_reference: u64,
        name: String,
        result: Result<DapSetVariableResult, String>,
    },
    ClassesRedefined {
        result: Result<DapRedefineClassesResult, String>,
    },
    Paused {
        epoch: u64,
        error: Option<String>,
    },
    FrameRestarted {
        epoch: u64,
        error: Option<String>,
    },
}

/// What the task reports: adapter events, the lifecycle, and command results.
#[derive(Debug)]
pub(super) enum DapReport {
    Event(DapEvent),
    Started(Result<DapCapabilities, String>),
    Done(DapResult),
    /// The session is over: disconnected and the adapter killed.
    Disconnected,
}

/// A [`DapReport`] and the session it belongs to.
#[derive(Debug)]
pub(super) struct Tagged {
    pub generation: u64,
    pub report: DapReport,
}

/// The editor's side of a running session task.
pub(super) struct SessionHandle {
    commands: mpsc::UnboundedSender<DapCommand>,
    stop: Arc<Notify>,
    task: JoinHandle<()>,
    killer: Arc<Mutex<Option<AdapterKiller>>>,
    stopping: bool,
}

impl SessionHandle {
    /// Starts the task: spawn the adapter, `initialize`, then serve commands.
    pub(super) fn spawn(
        generation: u64,
        command: String,
        args: Vec<String>,
        terminate_debuggee: bool,
        reports: mpsc::Sender<Tagged>,
    ) -> Self {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let stop = Arc::new(Notify::new());
        let killer = Arc::new(Mutex::new(None));
        let task = tokio::spawn(run_session(SessionTask {
            out: Reporter {
                generation,
                tx: reports,
            },
            command,
            args,
            terminate_debuggee,
            commands: command_rx,
            stop: stop.clone(),
            killer: killer.clone(),
        }));
        Self {
            commands,
            stop,
            task,
            killer,
            stopping: false,
        }
    }

    pub(super) fn send(&self, command: DapCommand) {
        let _ = self.commands.send(command);
    }

    /// Ends the session gracefully: the task drops what it is waiting for,
    /// sends `disconnect` (waiting at most two seconds), kills the adapter and
    /// reports [`DapReport::Disconnected`].
    pub(super) fn disconnect(&mut self) {
        if !std::mem::replace(&mut self.stopping, true) {
            self.stop.notify_one();
        }
    }

    /// The task is gone. Check this *before* draining the reports: whatever
    /// it sent has arrived by then.
    pub(super) fn task_finished(&self) -> bool {
        self.task.is_finished()
    }
}

impl Drop for SessionHandle {
    /// Dropping a session ends it for good: no task, no adapter process.
    fn drop(&mut self) {
        self.task.abort();
        let killer = self.killer.lock().ok().and_then(|mut slot| slot.take());
        if let Some(killer) = killer {
            killer.kill();
        }
    }
}

/// Sends reports tagged with the session's generation.
struct Reporter {
    generation: u64,
    tx: mpsc::Sender<Tagged>,
}

impl Reporter {
    async fn send(&self, report: DapReport) {
        let _ = self
            .tx
            .send(Tagged {
                generation: self.generation,
                report,
            })
            .await;
    }

    async fn result(&self, result: DapResult) {
        self.send(DapReport::Done(result)).await;
    }
}

struct SessionTask {
    out: Reporter,
    command: String,
    args: Vec<String>,
    terminate_debuggee: bool,
    commands: mpsc::UnboundedReceiver<DapCommand>,
    stop: Arc<Notify>,
    killer: Arc<Mutex<Option<AdapterKiller>>>,
}

fn kill_registered(killer: &Mutex<Option<AdapterKiller>>) {
    if let Some(killer) = killer.lock().ok().and_then(|mut slot| slot.take()) {
        killer.kill();
    }
}

async fn run_session(task: SessionTask) {
    let SessionTask {
        out,
        command,
        args,
        terminate_debuggee,
        mut commands,
        stop,
        killer,
    } = task;
    let (event_tx, mut event_rx) = mpsc::channel::<DapEvent>(256);

    // Starting can take as long as the adapter does; Stop does not wait for it.
    let started = tokio::select! {
        biased;
        _ = stop.notified() => None,
        started = start(&command, &args, event_tx, &killer) => Some(started),
    };
    let client = match started {
        None => {
            kill_registered(&killer);
            out.send(DapReport::Disconnected).await;
            return;
        }
        Some(Err(e)) => {
            kill_registered(&killer);
            out.send(DapReport::Started(Err(e.to_string()))).await;
            return;
        }
        Some(Ok((client, capabilities))) => {
            out.send(DapReport::Started(Ok(capabilities))).await;
            client
        }
    };

    // Events that arrived while initializing are forwarded after `Started`,
    // so the editor knows the capabilities before `initialized`.
    let forwarder = {
        let out = Reporter {
            generation: out.generation,
            tx: out.tx.clone(),
        };
        tokio::spawn(async move {
            while let Some(event) = event_rx.recv().await {
                out.send(DapReport::Event(event)).await;
            }
        })
    };

    let mut disconnect = false;
    loop {
        let command = tokio::select! {
            biased;
            _ = stop.notified() => {
                disconnect = true;
                break;
            }
            command = commands.recv() => command,
        };
        let Some(command) = command else { break };
        tokio::select! {
            biased;
            _ = stop.notified() => {
                disconnect = true;
                break;
            }
            _ = run_command(&client, command, &out) => {}
        }
    }

    forwarder.abort();
    if disconnect {
        let _ = client.disconnect(terminate_debuggee).await;
        client.kill();
        out.send(DapReport::Disconnected).await;
    } else {
        client.kill();
    }
}

async fn start(
    command: &str,
    args: &[String],
    event_tx: mpsc::Sender<DapEvent>,
    killer: &Mutex<Option<AdapterKiller>>,
) -> anyhow::Result<(DebugAdapterClient, DapCapabilities)> {
    let client = DebugAdapterClient::spawn(command, args, event_tx).await?;
    if let Ok(mut slot) = killer.lock() {
        *slot = Some(client.killer());
    }
    match client.initialize().await {
        Ok(capabilities) => Ok((client, capabilities)),
        Err(e) => {
            client.kill();
            Err(e)
        }
    }
}

async fn run_command(client: &DebugAdapterClient, command: DapCommand, out: &Reporter) {
    match command {
        DapCommand::Configure {
            attach,
            batches,
            exception_filters,
        } => {
            if let Err(e) = client.attach(attach).await {
                let failure = Some(format!("attach failed: {e}"));
                out.result(DapResult::Configured {
                    batches: Vec::new(),
                    failure,
                })
                .await;
                return;
            }
            let batches = send_breakpoints(client, batches, exception_filters).await;
            let failure = client
                .configuration_done()
                .await
                .err()
                .map(|e| format!("configurationDone failed: {e}"));
            out.result(DapResult::Configured { batches, failure }).await;
        }
        DapCommand::SyncBreakpoints {
            batches,
            exception_filters,
        } => {
            let batches = send_breakpoints(client, batches, exception_filters).await;
            out.result(DapResult::BreakpointsSynced { batches }).await;
        }
        DapCommand::Resume {
            kind,
            thread_id,
            epoch,
        } => {
            let result = match kind {
                ResumeKind::Continue => client.continue_(thread_id).await,
                ResumeKind::StepOver => client.next(thread_id).await,
                ResumeKind::StepIn => client.step_in(thread_id).await,
                ResumeKind::StepInTarget(target_id) => {
                    client.step_in_target(thread_id, Some(target_id)).await
                }
                ResumeKind::StepOut => client.step_out(thread_id).await,
                ResumeKind::StepBack => client.step_back(thread_id).await,
                ResumeKind::ReverseContinue => client.reverse_continue(thread_id).await,
            };
            let error = result.err().map(|e| e.to_string());
            out.result(DapResult::Resumed { kind, epoch, error }).await;
        }
        DapCommand::Pause { thread_id, epoch } => {
            let error = client.pause(thread_id).await.err().map(|e| e.to_string());
            out.result(DapResult::Paused { epoch, error }).await;
        }
        DapCommand::RestartFrame { frame_id, epoch } => {
            let error = client
                .restart_frame(frame_id)
                .await
                .err()
                .map(|e| e.to_string());
            out.result(DapResult::FrameRestarted { epoch, error }).await;
        }
        DapCommand::FetchState(fetch) => fetch_state(client, out, fetch).await,
        DapCommand::SelectFrame {
            epoch,
            frame_id,
            watches,
        } => {
            fetch_frame(client, out, epoch, frame_id, &[]).await;
            evaluate_watches(client, out, epoch, Some(frame_id), watches).await;
        }
        DapCommand::RefreshWatches {
            epoch,
            frame_id,
            watches,
        } => evaluate_watches(client, out, epoch, frame_id, watches).await,
        DapCommand::FetchVariables { epoch, reference } => {
            if let Ok(variables) = client.variables(reference).await {
                out.result(DapResult::Variables {
                    epoch,
                    reference,
                    variables,
                })
                .await;
            }
        }
        DapCommand::Evaluate {
            expression,
            frame_id,
        } => {
            let result = client
                .evaluate(&expression, frame_id, Some("repl"))
                .await
                .map_err(|e| e.to_string());
            out.result(DapResult::Evaluated { expression, result })
                .await;
        }
        DapCommand::Hover {
            expression,
            frame_id,
        } => {
            let result = hover_text(client, &expression, frame_id).await;
            out.result(DapResult::Hover { expression, result }).await;
        }
        DapCommand::SetVariable {
            epoch,
            variables_reference,
            name,
            value,
        } => {
            let result = client
                .set_variable(variables_reference, &name, &value)
                .await
                .map_err(|e| e.to_string());
            out.result(DapResult::VariableSet {
                epoch,
                variables_reference,
                name,
                result,
            })
            .await;
        }
        DapCommand::RedefineClasses { source_files } => {
            let result = client
                .redefine_classes(&source_files)
                .await
                .map_err(|e| e.to_string());
            out.result(DapResult::ClassesRedefined { result }).await;
        }
        DapCommand::EvaluateSync {
            expression,
            frame_id,
            reply,
        } => {
            let result = client
                .evaluate(&expression, frame_id, Some("repl"))
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::SetVariableSync {
            variables_reference,
            name,
            value,
            reply,
        } => {
            let result = client
                .set_variable(variables_reference, &name, &value)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::RedefineClassesSync {
            source_files,
            reply,
        } => {
            let result = client
                .redefine_classes(&source_files)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::RestartFrameSync { frame_id, reply } => {
            let result = client
                .restart_frame(frame_id)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::ExecutionTraceSync {
            action,
            index,
            limit,
            reply,
        } => {
            let result = client
                .execution_trace(&action, index, limit)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::RuntimeInfoSync {
            prefix,
            limit,
            include_threads,
            reply,
        } => {
            let result = client
                .runtime_info(prefix, limit, include_threads)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        DapCommand::RunToCursor {
            path,
            breakpoints,
            thread_id,
            epoch,
        } => {
            let source = DapSource {
                name: path.file_name().map(|n| n.to_string_lossy().to_string()),
                path: Some(path.to_string_lossy().to_string()),
            };
            let error = match client.set_breakpoints(&source, &breakpoints).await {
                Ok(_) => client
                    .continue_(thread_id)
                    .await
                    .err()
                    .map(|e| e.to_string()),
                Err(e) => Some(format!("failed to set temporary breakpoint: {e}")),
            };
            out.result(DapResult::Resumed {
                kind: ResumeKind::Continue,
                epoch,
                error,
            })
            .await;
        }
        DapCommand::FetchSource {
            epoch,
            source_reference,
            name,
            line,
        } => {
            let result = client
                .source(source_reference)
                .await
                .map_err(|e| e.to_string());
            out.result(DapResult::SourceLoaded {
                epoch,
                source_reference,
                name,
                line,
                result,
            })
            .await;
        }
        DapCommand::AddWatchpoint {
            target,
            access_type,
            variables_reference,
            frame_id,
            condition,
            hit_condition,
            existing,
        } => {
            let result = add_watchpoint_via_client(
                client,
                &target,
                &access_type,
                variables_reference,
                frame_id,
                condition.clone(),
                hit_condition.clone(),
                existing,
            )
            .await;
            out.result(DapResult::WatchpointAdded {
                target,
                access_type,
                condition,
                hit_condition,
                result,
            })
            .await;
        }
        DapCommand::SyncWatchpoints { watchpoints } => {
            let result = client
                .set_data_breakpoints(&watchpoints)
                .await
                .map_err(|e| e.to_string());
            out.result(DapResult::WatchpointsSynced { result }).await;
        }
        DapCommand::AddWatchpointSync {
            target,
            access_type,
            variables_reference,
            frame_id,
            condition,
            hit_condition,
            existing,
            reply,
        } => {
            let result = add_watchpoint_via_client(
                client,
                &target,
                &access_type,
                variables_reference,
                frame_id,
                condition,
                hit_condition,
                existing,
            )
            .await;
            let _ = reply.send(result);
        }
        DapCommand::SyncWatchpointsSync { watchpoints, reply } => {
            let result = client
                .set_data_breakpoints(&watchpoints)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn add_watchpoint_via_client(
    client: &DebugAdapterClient,
    target: &str,
    access_type: &str,
    variables_reference: Option<u64>,
    frame_id: Option<u64>,
    condition: Option<String>,
    hit_condition: Option<String>,
    mut existing: Vec<DapDataBreakpoint>,
) -> Result<(DapDataBreakpointInfo, Vec<DapBreakpoint>), String> {
    let info = client
        .data_breakpoint_info(target, variables_reference, frame_id)
        .await
        .map_err(|e| e.to_string())?;
    let Some(data_id) = info.data_id.clone() else {
        return Err(if info.description.is_empty() {
            format!("Cannot watch '{target}': adapter returned no dataId")
        } else {
            info.description
        });
    };
    existing.retain(|bp| bp.data_id != data_id);
    existing.push(DapDataBreakpoint {
        data_id,
        access_type: Some(access_type.to_string()),
        condition,
        hit_condition,
    });
    let verified = client
        .set_data_breakpoints(&existing)
        .await
        .map_err(|e| e.to_string())?;
    Ok((info, verified))
}

/// Sends each file's breakpoints, then the exception filters. Failures stay
/// in the outcomes: a breakpoint that cannot be set is not a failed session.
async fn send_breakpoints(
    client: &DebugAdapterClient,
    batches: Vec<BreakpointBatch>,
    exception_filters: Option<Vec<String>>,
) -> Vec<BatchOutcome> {
    let mut outcomes = Vec::new();
    for batch in batches {
        let source = DapSource {
            name: batch
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string()),
            path: Some(batch.path.to_string_lossy().to_string()),
        };
        let reply = client
            .set_breakpoints(&source, &batch.breakpoints)
            .await
            .map_err(|e| e.to_string());
        outcomes.push(BatchOutcome { batch, reply });
    }
    if let Some(filters) = exception_filters {
        let _ = client.set_exception_breakpoints(&filters).await;
    }
    outcomes
}

async fn fetch_state(client: &DebugAdapterClient, out: &Reporter, fetch: StateFetch) {
    let StateFetch {
        epoch,
        thread_id,
        exception_thread,
        expanded,
        watches,
        fetch_step_in_targets,
    } = fetch;
    let Ok(frames) = client.stack_trace(thread_id).await else {
        return;
    };
    let top_frame = frames.first().map(|frame| frame.id);
    out.result(DapResult::Frames { epoch, frames }).await;
    if let Some(thread) = exception_thread {
        let summary = client
            .exception_info(thread)
            .await
            .ok()
            .map(|i| i.summary());
        out.result(DapResult::Exception { epoch, summary }).await;
    }
    if let Ok(response) = client.threads().await {
        out.result(DapResult::Threads {
            epoch,
            threads: response.threads,
            deadlocks: response.deadlocks,
        })
        .await;
    }
    let Some(frame_id) = top_frame else { return };
    if fetch_step_in_targets {
        if let Ok(targets) = client.step_in_targets(frame_id).await {
            out.result(DapResult::StepInTargets {
                epoch,
                frame_id,
                targets,
            })
            .await;
        }
    }
    fetch_frame(client, out, epoch, frame_id, &expanded).await;
    evaluate_watches(client, out, epoch, Some(frame_id), watches).await;
}

/// A frame's scopes, the variables of the cheap ones and of `expanded`.
async fn fetch_frame(
    client: &DebugAdapterClient,
    out: &Reporter,
    epoch: u64,
    frame_id: u64,
    expanded: &[u64],
) {
    let mut references = Vec::new();
    if let Ok(scopes) = client.scopes(frame_id).await {
        references.extend(
            scopes
                .iter()
                .filter(|scope| !scope.expensive)
                .map(|scope| scope.variables_reference),
        );
        out.result(DapResult::Scopes {
            epoch,
            frame_id,
            scopes,
        })
        .await;
    }
    let scope_refs: std::collections::HashSet<u64> = references.iter().copied().collect();
    references.extend_from_slice(expanded);
    let mut fetched: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut this_refs: Vec<u64> = Vec::new();
    for reference in references {
        if !fetched.insert(reference) {
            continue;
        }
        if let Ok(variables) = client.variables(reference).await {
            if scope_refs.contains(&reference) {
                for var in &variables {
                    if var.name == "this" && var.variables_reference > 0 {
                        this_refs.push(var.variables_reference);
                    }
                }
            }
            out.result(DapResult::Variables {
                epoch,
                reference,
                variables,
            })
            .await;
        }
    }
    // Shallow-fetch `this` instance fields so inline debug value hints can
    // display referenced fields (`this.foo` / `foo`) immediately on stop
    // without auto-expanding `this` in the Variables tree.
    for reference in this_refs {
        if !fetched.insert(reference) {
            continue;
        }
        if let Ok(variables) = client.variables(reference).await {
            out.result(DapResult::Variables {
                epoch,
                reference,
                variables,
            })
            .await;
        }
    }
}

async fn evaluate_watches(
    client: &DebugAdapterClient,
    out: &Reporter,
    epoch: u64,
    frame_id: Option<u64>,
    watches: Vec<String>,
) {
    for expression in watches {
        let result = client
            .evaluate(&expression, frame_id, Some("watch"))
            .await
            .map_err(|e| e.to_string());
        out.result(DapResult::Watch {
            epoch,
            frame_id,
            expression,
            result,
        })
        .await;
    }
}

/// `expr = value`, its type and its first children, for the `K` popup.
async fn hover_text(
    client: &DebugAdapterClient,
    expression: &str,
    frame_id: Option<u64>,
) -> Result<String, String> {
    let (result, type_, reference) = client
        .evaluate(expression, frame_id, Some("hover"))
        .await
        .map_err(|e| e.to_string())?;
    let mut text = format!("{expression} = {result}");
    if let Some(type_) = type_.filter(|t| !t.is_empty()) {
        text.push_str(&format!("\ntype: {type_}"));
    }
    if reference > 0 {
        if let Ok(children) = client.variables(reference).await {
            text.push('\n');
            for child in children.iter().take(20) {
                text.push_str(&format!("\n  {} = {}", child.name, child.value));
            }
            if children.len() > 20 {
                text.push_str(&format!("\n  ... {} more", children.len() - 20));
            }
        }
    }
    Ok(text)
}
