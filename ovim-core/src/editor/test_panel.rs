//! Right-side test panel: live state for `<Space>t` test runs.
//!
//! Test runs stream their output line-by-line into a `TestRun` record shown
//! in a dedicated panel on the right side of the editor (toggled with
//! `<Space>tt` / `:TestPanel`). The panel keeps a short history of runs so
//! you can see at a glance what passed recently. Its header has a Watch
//! button (`<Space>tw` / `:TestWatch`) and a Close button.

use crate::editor::Editor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Cap on retained output lines per run. Test logs can be huge; the panel is
/// a tail view and `:TestOutput` has the full log.
const MAX_RUN_LINES: usize = 5_000;
/// Cap on retained run history.
const MAX_RUNS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestRunStatus {
    Running,
    Passed,
    Failed,
    /// Superseded by a newer run before finishing.
    Cancelled,
}

/// A source position reported by a test framework.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSourceLocation {
    pub path: PathBuf,
    /// 1-indexed line, matching test-runner output and quickfix conventions.
    pub line: usize,
    /// 1-indexed column when the runner reports one.
    pub column: Option<usize>,
}

/// Structured failure data produced by the output adapter layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFailure {
    pub test_name: Option<String>,
    pub message: String,
    pub location: Option<TestSourceLocation>,
    pub frames: Vec<TestSourceLocation>,
}

/// One test invocation, streamed live and kept in panel history.
#[derive(Debug, Clone)]
pub struct TestRun {
    /// Short human label: "nearest", "file", "suite", "re-run".
    pub scope_label: &'static str,
    pub command: String,
    /// Display name of the working directory (package/project root).
    pub dir_name: String,
    /// Absolute working directory used to resolve runner-relative locations.
    pub cwd: PathBuf,
    pub status: TestRunStatus,
    pub lines: Vec<String>,
    /// Lines dropped from the front once `MAX_RUN_LINES` was exceeded.
    pub truncated: usize,
    pub started: Instant,
    pub duration: Option<Duration>,
    /// Parsed pass/fail summary, e.g. "12 passed, 1 failed".
    pub summary: Option<String>,
    /// Parsed failures; the panel never needs to interpret raw console text.
    pub failures: Vec<TestFailure>,
}

impl TestRun {
    pub(crate) fn push_line(&mut self, line: String) {
        let clean = if line.contains('\x1b') {
            crate::launch::diagnostics::strip_ansi(&line).into_owned()
        } else {
            line
        };
        self.lines.push(clean);
        if self.lines.len() > MAX_RUN_LINES {
            let excess = self.lines.len() - MAX_RUN_LINES;
            self.lines.drain(..excess);
            self.truncated += excess;
        }
    }

    /// Elapsed time: final duration once finished, wall clock while running.
    pub fn elapsed(&self) -> Duration {
        self.duration.unwrap_or_else(|| self.started.elapsed())
    }
}

/// A button in the test panel's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPanelButton {
    /// Turns test watch on or off (`<Space>tw`).
    Watch,
    /// Closes the panel (`<Space>tt`).
    Close,
}

#[derive(Default)]
pub struct TestPanelState {
    pub open: bool,
    /// The user has been told that test watch does nothing for this language
    /// server. Cleared when watch is turned on again.
    pub(crate) watch_unsupported_noted: bool,
    /// Columns added to (or taken from) the default panel width.
    pub width_delta: i16,
    /// Run history, newest last.
    pub runs: Vec<TestRun>,
}

impl TestPanelState {
    pub fn latest(&self) -> Option<&TestRun> {
        self.runs.last()
    }

    /// Starts tracking a new run; any still-running previous run is marked
    /// cancelled (its process has been stopped by the launch flow).
    pub(crate) fn start_run(&mut self, scope_label: &'static str, command: String, cwd: PathBuf) {
        for run in &mut self.runs {
            if run.status == TestRunStatus::Running {
                run.status = TestRunStatus::Cancelled;
                run.duration = Some(run.started.elapsed());
            }
        }
        let dir_name = cwd
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());
        self.runs.push(TestRun {
            scope_label,
            command,
            dir_name,
            cwd,
            status: TestRunStatus::Running,
            lines: Vec::new(),
            truncated: 0,
            started: Instant::now(),
            duration: None,
            summary: None,
            failures: Vec::new(),
        });
        if self.runs.len() > MAX_RUNS {
            let excess = self.runs.len() - MAX_RUNS;
            self.runs.drain(..excess);
        }
        self.open = true;
    }
}

impl Editor {
    pub fn test_panel(&self) -> &TestPanelState {
        &self.build.test_panel
    }

    pub fn is_test_panel_open(&self) -> bool {
        self.build.test_panel.open
    }

    pub(crate) fn set_test_panel_width_delta(&mut self, delta: i32) {
        self.build.test_panel.width_delta = delta.clamp(-20, 80) as i16;
        self.mark_dirty();
    }

    /// `<Space>tt` / `:TestPanel` - toggle the test panel.
    pub fn toggle_test_panel(&mut self) {
        if self.build.test_panel.open {
            self.close_test_panel();
            return;
        }
        self.build.test_panel.open = true;
        if self.build.test_panel.runs.is_empty() {
            self.set_status_message(
                "Test panel open. <Space>tn runs the nearest test, <Space>tf the file".to_string(),
            );
        }
        self.mark_dirty();
    }

    /// Hide the test panel without affecting a test running in the background.
    pub fn close_test_panel(&mut self) {
        self.build.test_panel.open = false;
        self.render_cache.test_panel_drag = None;
        self.render_cache.test_panel_buttons.clear();
        self.render_cache.hovered_test_panel_button = None;
        self.mark_dirty();
    }

    /// `<Space>tw` - turn test watch on or off.
    pub fn toggle_test_watch(&mut self) {
        let message = self.set_test_watch(!self.options.test_watch);
        self.set_status_message(message.to_string());
    }

    /// `:TestWatch on|off`. Returns the line for the status bar.
    pub fn set_test_watch(&mut self, on: bool) -> &'static str {
        self.options.test_watch = on;
        self.build.test_panel.watch_unsupported_noted = false;
        self.mark_dirty();
        if on {
            "Test watch on: impacted tests run when you save"
        } else {
            "Test watch off"
        }
    }

    /// A click on a button in the test panel's header.
    pub fn press_test_panel_button(&mut self, button: TestPanelButton) {
        match button {
            TestPanelButton::Watch => self.toggle_test_watch(),
            TestPanelButton::Close => self.close_test_panel(),
        }
    }

    /// Tells the user, once, that saving does not run tests in this file:
    /// its language server cannot find the tests a change affects.
    pub(crate) fn note_test_watch_unsupported(&mut self, language_id: &str) {
        if std::mem::replace(&mut self.build.test_panel.watch_unsupported_noted, true) {
            return;
        }
        self.set_status_message(format!(
            "Test watch does nothing here: the {language_id} language server cannot find impacted tests (Hyperion can, for Java and Kotlin)"
        ));
    }

    /// `<Space>to` / `:TestOutput` - open the raw output of the last
    /// test/make run in a scratch buffer.
    pub fn open_test_output_buffer(&mut self) {
        let Some(output) = self.build.last_make_output.clone() else {
            self.set_status_message("No make/test output available".to_string());
            return;
        };
        let buf = crate::buffer::Buffer::new_from_str(&output);
        let idx = self.push_buffer(buf);
        self.switch_to_buffer(idx);
        self.set_status_message("Make/test output".to_string());
    }

    /// Finishes the panel's latest run of a shell test command: status,
    /// summary and failures are parsed from the output it streamed.
    pub(crate) fn finish_shell_test_run(&mut self, success: bool) {
        let Some(run) = self.build.test_panel.runs.last_mut() else {
            return;
        };
        run.status = if success {
            TestRunStatus::Passed
        } else {
            TestRunStatus::Failed
        };
        run.duration = Some(run.started.elapsed());
        let output = run.lines.join("\n");
        run.summary = extract_summary(&run.lines);
        run.failures = parse_test_failures(&output, &run.cwd);
        let elapsed = format_duration(run.duration.unwrap_or_default());
        let summary = run.summary.clone();
        let command = run.command.clone();

        // Keep :TestOutput working on the full log.
        self.build.last_make_output = Some(output.clone());

        // Populate the quickfix list silently so :cn / <Space>tv style
        // navigation works, but let the panel be the visible surface
        // (no auto-jump, no bottom window).
        let entries = run
            .failures
            .iter()
            .filter_map(failure_quickfix_entry)
            .collect::<Vec<_>>();
        if !entries.is_empty() {
            self.set_quickfix_list(entries, format!("test {}", command));
        }

        let status = match (success, summary) {
            (true, Some(s)) => format!("✓ Tests passed in {} ({})", elapsed, s),
            (true, None) => format!("✓ Tests passed in {}", elapsed),
            (false, Some(s)) => format!("✗ Tests failed in {} ({})", elapsed, s),
            (false, None) => format!("✗ Tests failed in {}", elapsed),
        };
        self.set_status_message(status);
    }

    /// Records a completed test run returned as a structured JSON envelope
    /// (for example from an LSP `workspace/executeCommand` code lens such as
    /// `hyperion.runTest`). Returns `true` when `envelope` matched the
    /// structured test-result schema and was displayed in the test panel.
    pub(crate) fn record_structured_test_run(
        &mut self,
        scope_label: &'static str,
        command: String,
        cwd: PathBuf,
        source_file: Option<&Path>,
        duration: Duration,
        envelope: &serde_json::Value,
    ) -> bool {
        let Some(parsed) = parse_structured_test_envelope(envelope, &cwd, source_file) else {
            return false;
        };

        self.build
            .test_panel
            .start_run(scope_label, command.clone(), cwd);
        let Some(run) = self.build.test_panel.runs.last_mut() else {
            return false;
        };
        for line in parsed.lines {
            run.push_line(line);
        }
        run.status = if parsed.success {
            TestRunStatus::Passed
        } else {
            TestRunStatus::Failed
        };
        run.duration = Some(duration);
        run.summary = parsed.summary.clone();
        run.failures = parsed.failures;
        let output = run.lines.join("\n");
        let entries = run
            .failures
            .iter()
            .filter_map(failure_quickfix_entry)
            .collect::<Vec<_>>();
        self.build.last_make_output = Some(output);
        if !entries.is_empty() {
            self.set_quickfix_list(entries, format!("test {}", command));
        }

        let elapsed = format_duration(duration);
        let status = match (parsed.success, parsed.summary) {
            (true, Some(s)) => format!("✓ Tests passed in {} ({})", elapsed, s),
            (true, None) => format!("✓ Tests passed in {}", elapsed),
            (false, Some(s)) => format!("✗ Tests failed in {} ({})", elapsed, s),
            (false, None) => format!("✗ Tests failed in {}", elapsed),
        };
        self.apply_inline_test_decorations_from_envelope(envelope);
        self.set_status_message(status);
        self.mark_dirty();
        true
    }

    /// Paint end-of-line `DecorationSource::TestResult` badges (`✓ 3ms` / `✗ <msg>`)
    /// directly onto test method lines in the active buffer from a structured
    /// test result JSON envelope (returned by `hyperion.runTest`,
    /// `hyperion.runImpactedTests`, or `hyperion.verifyChange`).
    pub(crate) fn apply_inline_test_decorations_from_envelope(
        &mut self,
        envelope: &serde_json::Value,
    ) {
        use crate::color::Color;
        use crate::editor::decoration::{
            Decoration, DecorationPlacement, DecorationSource, DecorationStyle,
        };

        let Some(tests) = envelope.get("tests").and_then(|v| v.as_array()) else {
            return;
        };

        let active_path = self.buffer().file_path().map(PathBuf::from);
        let active_canon = active_path
            .as_deref()
            .and_then(|p| p.canonicalize().ok())
            .or_else(|| active_path.clone());
        let active_stem = active_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_string);

        let rope = self.buffer().rope().clone();
        let line_count = rope.len_lines();
        let version = self.buffer().version();

        let mut decorations = Vec::new();
        for item in tests {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(line_u64) = obj.get("line").and_then(|v| v.as_u64()) else {
                continue;
            };
            let line_idx = line_u64 as usize;
            if line_idx >= line_count {
                continue;
            }

            // Filter to tests belonging to the currently open buffer when URI or className is given.
            let matches_buffer = if let Some(uri_str) = obj.get("uri").and_then(|v| v.as_str()) {
                let item_path = uri_str
                    .strip_prefix("file://")
                    .map(PathBuf::from)
                    .map(|p| p.canonicalize().unwrap_or(p));
                match (&active_canon, item_path) {
                    (Some(cur), Some(item_p)) => *cur == item_p,
                    _ => true,
                }
            } else if let (Some(stem), Some(cls)) = (
                active_stem.as_deref(),
                obj.get("className").and_then(|v| v.as_str()),
            ) {
                let simple = cls.rsplit('.').next().unwrap_or(cls);
                simple == stem
            } else {
                true
            };
            if !matches_buffer {
                continue;
            }

            let status = obj
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    if obj.get("passed").and_then(|v| v.as_bool()).unwrap_or(false) {
                        "passed"
                    } else if obj
                        .get("skipped")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        "skipped"
                    } else {
                        "failed"
                    }
                });
            let duration_ms = obj.get("durationMs").and_then(|v| v.as_u64());
            let (text, fg) = match status {
                "passed" => {
                    let badge = match duration_ms {
                        Some(ms) => format!("  ✓ {ms}ms"),
                        None => "  ✓ pass".to_string(),
                    };
                    (badge, Color::Green)
                }
                "skipped" => ("  - skipped".to_string(), Color::DarkGray),
                _ => {
                    let msg = obj
                        .get("failureMessage")
                        .and_then(|v| v.as_str())
                        .or_else(|| obj.get("failureClass").and_then(|v| v.as_str()))
                        .unwrap_or("failed");
                    let first = msg.lines().next().unwrap_or(msg).trim();
                    let short: String = if first.chars().count() > 48 {
                        format!("{}…", first.chars().take(47).collect::<String>())
                    } else {
                        first.to_string()
                    };
                    let badge = match duration_ms {
                        Some(ms) => format!("  ✗ {short} ({ms}ms)"),
                        None => format!("  ✗ {short}"),
                    };
                    (badge, Color::Red)
                }
            };

            decorations.push(Decoration {
                placement: DecorationPlacement::EndOfLine {
                    char_offset: rope.line_to_char(line_idx),
                },
                source: DecorationSource::TestResult,
                display_width: crate::display::display_width(&text, 1),
                text,
                style: DecorationStyle::new(fg).with_italic(),
                priority: 15,
                source_version: version as u64,
            });
        }

        if !decorations.is_empty() {
            self.decorations
                .replace_source(DecorationSource::TestResult, decorations, &rope);
        }
    }
}

/// Where the server says the test is declared: its `uri` and 0-based `line`.
fn declared_test_location(
    item: &serde_json::Map<String, serde_json::Value>,
) -> Option<TestSourceLocation> {
    let path = item.get("uri")?.as_str()?.strip_prefix("file://")?;
    let line = item.get("line")?.as_u64()?;
    Some(TestSourceLocation {
        path: PathBuf::from(path),
        line: usize::try_from(line).ok()? + 1,
        column: None,
    })
}

struct StructuredTestResult {
    success: bool,
    summary: Option<String>,
    lines: Vec<String>,
    failures: Vec<TestFailure>,
}

fn parse_structured_test_envelope(
    envelope: &serde_json::Value,
    cwd: &Path,
    source_file: Option<&Path>,
) -> Option<StructuredTestResult> {
    let obj = envelope.as_object()?;
    let tests = obj.get("tests").and_then(|v| v.as_array());
    let total = obj.get("total").and_then(|v| v.as_u64());
    let passed = obj.get("passed").and_then(|v| v.as_u64());
    let failed = obj.get("failed").and_then(|v| v.as_u64());
    let skipped = obj.get("skipped").and_then(|v| v.as_u64()).unwrap_or(0);
    if tests.is_none() && (total.is_none() || passed.is_none() || failed.is_none()) {
        return None;
    }

    let timed_out = obj
        .get("timedOut")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let summary_text = obj.get("summary").and_then(|v| v.as_str());
    let class_name = obj.get("className").and_then(|v| v.as_str()).unwrap_or("");

    let mut lines = Vec::new();
    let mut failures = Vec::new();
    let mut counted_passed = 0u64;
    let mut counted_failed = 0u64;
    let mut counted_skipped = 0u64;

    if let Some(items) = tests {
        for item in items {
            let Some(item_obj) = item.as_object() else {
                continue;
            };
            // hyperion-lsp sends `"displayName": null` for a test without
            // `@DisplayName`, so each key counts only when it holds a name.
            let method = ["displayName", "methodName"]
                .into_iter()
                .filter_map(|key| item_obj.get(key)?.as_str())
                .find(|name| !name.is_empty())
                .unwrap_or("test");
            let item_class = item_obj
                .get("className")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(class_name);
            let status = item_obj
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    if item_obj
                        .get("passed")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        "passed"
                    } else if item_obj
                        .get("skipped")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        "skipped"
                    } else {
                        "failed"
                    }
                });
            let duration_ms = item_obj.get("durationMs").and_then(|v| v.as_u64());
            let dur_suffix = duration_ms
                .map(|ms| format!(" ({ms}ms)"))
                .unwrap_or_default();
            match status {
                "passed" => {
                    counted_passed += 1;
                    lines.push(format!("✓ {method}{dur_suffix}"));
                }
                "skipped" => {
                    counted_skipped += 1;
                    lines.push(format!("- {method} (skipped)"));
                }
                _ => {
                    counted_failed += 1;
                    lines.push(format!("✗ {method}{dur_suffix}"));
                    let failure_class = item_obj
                        .get("failureClass")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());
                    let failure_message = item_obj
                        .get("failureMessage")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());
                    let combined_message = match (failure_class, failure_message) {
                        (Some(cls), Some(msg)) => format!("{cls}: {msg}"),
                        (Some(cls), None) => cls.to_string(),
                        (None, Some(msg)) => msg.to_string(),
                        (None, None) => "Test failed".to_string(),
                    };
                    // The panel is narrow, so the row drops the package of
                    // the exception: `AssertionFailedError: expected: <1>`.
                    let short_class =
                        failure_class.map(|cls| cls.rsplit('.').next().unwrap_or(cls));
                    lines.push(match (short_class, failure_message) {
                        (Some(cls), Some(msg)) => format!("  {cls}: {msg}"),
                        _ => format!("  {combined_message}"),
                    });

                    let mut frames = Vec::new();
                    if let Some(stack) = item_obj.get("stackTrace").and_then(|v| v.as_array()) {
                        for frame_val in stack {
                            if let Some(frame_str) = frame_val.as_str() {
                                lines.push(format!("    {frame_str}"));
                                if let Some(loc) =
                                    parse_jvm_stack_frame(frame_str, cwd, source_file)
                                {
                                    frames.push(loc);
                                }
                            }
                        }
                    }
                    let location = frames
                        .first()
                        .cloned()
                        .or_else(|| declared_test_location(item_obj))
                        .or_else(|| {
                            source_file.map(|p| TestSourceLocation {
                                path: resolve_test_path(cwd, p),
                                line: 1,
                                column: None,
                            })
                        });
                    let test_name = if item_class.is_empty() {
                        method.to_string()
                    } else {
                        format!("{item_class}.{method}")
                    };
                    failures.push(TestFailure {
                        test_name: Some(test_name),
                        message: combined_message,
                        location,
                        frames,
                    });
                }
            }
            for stream_key in ["stdout", "stderr"] {
                if let Some(text) = item_obj
                    .get(stream_key)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    for line in text.lines() {
                        lines.push(format!("  {line}"));
                    }
                }
            }
        }
    }

    let passed = passed.unwrap_or(counted_passed);
    let failed = failed.unwrap_or(counted_failed);
    let skipped = if obj.contains_key("skipped") {
        skipped
    } else {
        counted_skipped
    };
    let total = total.unwrap_or(passed + failed + skipped);

    if lines.is_empty() {
        if let Some(s) = summary_text {
            lines.push(s.to_string());
        }
    }

    let summary_looks_like_error = summary_text.is_some_and(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("fail")
            || lower.contains("error")
            || lower.contains("panic")
            || lower.contains("timed out")
    });
    let success = failed == 0 && !timed_out && !(total == 0 && summary_looks_like_error);

    let summary = if total > 0 {
        let mut parts = Vec::new();
        parts.push(format!("{passed} passed"));
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        if skipped > 0 {
            parts.push(format!("{skipped} skipped"));
        }
        Some(parts.join(", "))
    } else {
        summary_text.map(str::to_string)
    };

    Some(StructuredTestResult {
        success,
        summary,
        lines,
        failures,
    })
}

/// Parses a JVM stack frame such as `at pkg.FooTest.bar(FooTest.java:42)` or
/// `FooTest.kt:42` into a `TestSourceLocation`, preferring `source_file` when
/// its basename matches the frame filename.
fn parse_jvm_stack_frame(
    frame: &str,
    cwd: &Path,
    source_file: Option<&Path>,
) -> Option<TestSourceLocation> {
    let inside = frame
        .rsplit_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap_or(frame.trim());
    let (file_part, line_str) = inside.rsplit_once(':')?;
    let line: usize = line_str.parse().ok()?;
    if line == 0 || file_part.is_empty() {
        return None;
    }
    let path = if let Some(src) = source_file {
        let src_name = src.file_name().and_then(|n| n.to_str());
        let frame_name = Path::new(file_part).file_name().and_then(|n| n.to_str());
        if src_name.is_some() && src_name == frame_name {
            resolve_test_path(cwd, src)
        } else {
            resolve_test_path(cwd, Path::new(file_part))
        }
    } else {
        resolve_test_path(cwd, Path::new(file_part))
    };
    Some(TestSourceLocation {
        path,
        line,
        column: None,
    })
}

fn failure_quickfix_entry(failure: &TestFailure) -> Option<crate::editor::QuickfixEntry> {
    let location = failure.location.as_ref()?;
    Some(crate::editor::QuickfixEntry::error(
        Some(location.path.clone()),
        location.line,
        location.column.unwrap_or(0),
        failure.message.clone(),
    ))
}

/// Converts framework-specific human output into a stable result model.
/// Built-in runners can move to machine-readable reporters later without
/// changing panel rendering or source navigation.
pub fn parse_test_failures(output: &str, cwd: &Path) -> Vec<TestFailure> {
    let mut failures = Vec::new();

    // Preserve compiler errors and Rust panic support already understood by
    // the quickfix parser, then supplement it with runtime stack formats.
    for entry in crate::launch::diagnostics::parse_compiler_output(output) {
        if entry.entry_type != crate::editor::QuickfixEntryType::Error {
            continue;
        }
        let Some(path) = entry.filename else { continue };
        // JavaScript stack frames are parsed below after removing their
        // function-name/parenthesis wrapper. The generic compiler parser
        // otherwise mistakes that wrapper for part of the filename.
        if path.to_string_lossy().starts_with("at ") {
            continue;
        }
        let location = TestSourceLocation {
            path: resolve_test_path(cwd, &path),
            line: entry.lnum,
            column: (entry.col > 0).then_some(entry.col),
        };
        push_failure(&mut failures, location, entry.text);
    }

    let lines: Vec<&str> = output.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let parsed = parse_js_frame(trimmed).or_else(|| parse_pytest_or_go_location(trimmed));
        let Some((path, line, column)) = parsed else {
            continue;
        };
        if path
            .components()
            .any(|part| part.as_os_str() == "node_modules")
        {
            continue;
        }
        let location = TestSourceLocation {
            path: resolve_test_path(cwd, &path),
            line,
            column,
        };
        let message = nearby_failure_message(&lines, index);
        push_failure(&mut failures, location, message);
    }
    failures
}

fn resolve_test_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn push_failure(failures: &mut Vec<TestFailure>, location: TestSourceLocation, message: String) {
    if let Some(existing) = failures.iter_mut().find(|failure| {
        failure
            .location
            .as_ref()
            .is_some_and(|candidate| candidate == &location)
    }) {
        if (existing.message.is_empty()
            || existing.message.starts_with("in ")
            || existing.message == ")")
            && !message.is_empty()
        {
            existing.message = message;
        }
        return;
    }
    failures.push(TestFailure {
        test_name: None,
        message,
        location: Some(location.clone()),
        frames: vec![location],
    });
}

/// JavaScript stacks: `at name (path:line:col)` or `at path:line:col`.
fn parse_js_frame(line: &str) -> Option<(PathBuf, usize, Option<usize>)> {
    let frame = line.strip_prefix("at ")?;
    let location = frame
        .rsplit_once('(')
        .map(|(_, value)| value)
        .unwrap_or(frame)
        .trim_end_matches(')');
    parse_path_line_column(location, true)
}

/// pytest: `tests/test_x.py:12: in test_x`; Go: `file_test.go:12: message`.
fn parse_pytest_or_go_location(line: &str) -> Option<(PathBuf, usize, Option<usize>)> {
    let (path, line_number, column) = parse_path_line_column(line, false)?;
    let extension = path.extension()?.to_string_lossy();
    matches!(
        extension.as_ref(),
        "py" | "go" | "rs" | "js" | "jsx" | "ts" | "tsx"
    )
    .then_some((path, line_number, column))
}

fn parse_path_line_column(
    text: &str,
    require_column: bool,
) -> Option<(PathBuf, usize, Option<usize>)> {
    let mut parts = text.rsplitn(3, ':');
    let tail = parts.next()?.trim();
    let middle = parts.next()?.trim();
    let head = parts.next()?.trim();

    if let (Ok(column), Ok(line)) = (tail.parse::<usize>(), middle.parse::<usize>()) {
        return Some((PathBuf::from(head), line, Some(column)));
    }
    if require_column {
        return None;
    }

    // The final field is descriptive text rather than a column.
    let line = middle.parse::<usize>().ok()?;
    Some((PathBuf::from(head), line, None))
}

fn nearby_failure_message(lines: &[&str], location_index: usize) -> String {
    lines[..location_index]
        .iter()
        .rev()
        .map(|line| line.trim())
        .find(|line| {
            !line.is_empty()
                && !line.starts_with("at ")
                && !line.starts_with("File ")
                && !line.contains("Traceback")
        })
        .unwrap_or("test failed")
        .trim_start_matches("E   ")
        .to_string()
}

/// Human-readable duration: "0.4s", "12.3s", "2m 05s".
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 60.0 {
        format!("{:.1}s", secs)
    } else {
        format!("{}m {:02}s", d.as_secs() / 60, d.as_secs() % 60)
    }
}

/// Extracts a pass/fail summary from runner output, aggregating across
/// multiple summary lines (cargo prints one per target).
///
/// Understands cargo ("N passed; M failed"), pytest/vitest/jest style
/// ("N passed", "M failed") and falls back to None when nothing matches.
pub fn extract_summary(lines: &[String]) -> Option<String> {
    let mut passed: usize = 0;
    let mut failed: usize = 0;
    let mut found = false;

    for line in lines {
        // cargo: "test result: ok. 39 passed; 0 failed; 0 ignored; ..."
        if let Some(rest) = line.trim_start().strip_prefix("test result:") {
            if let (Some(p), Some(f)) =
                (count_before(rest, " passed"), count_before(rest, " failed"))
            {
                passed += p;
                failed += f;
                found = true;
            }
            continue;
        }
        // pytest: "==== 1 failed, 12 passed in 0.21s ====" (also matches
        // vitest/jest "Tests  1 failed | 12 passed (13)" loosely)
        let is_summary_line = (line.contains("passed") || line.contains("failed"))
            && (line.contains("====") || line.trim_start().starts_with("Tests"));
        if is_summary_line {
            if let Some(p) = count_before(line, " passed") {
                passed += p;
                found = true;
            }
            if let Some(f) = count_before(line, " failed") {
                failed += f;
                found = true;
            }
        }
    }

    if !found {
        return None;
    }
    if failed > 0 {
        Some(format!("{} passed, {} failed", passed, failed))
    } else {
        Some(format!("{} passed", passed))
    }
}

/// The number immediately preceding `marker` in `s`, e.g.
/// `count_before("12 passed in", " passed")` → `Some(12)`.
fn count_before(s: &str, marker: &str) -> Option<usize> {
    let idx = s.find(marker)?;
    let before = &s[..idx];
    let num: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    num.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn summary_cargo_aggregates_multiple_targets() {
        let out = lines(&[
            "running 3 tests",
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
            "running 2 tests",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out",
        ]);
        assert_eq!(extract_summary(&out).as_deref(), Some("4 passed, 1 failed"));
    }

    #[test]
    fn summary_pytest() {
        let out = lines(&["========= 1 failed, 12 passed in 0.21s ========="]);
        assert_eq!(
            extract_summary(&out).as_deref(),
            Some("12 passed, 1 failed")
        );
    }

    #[test]
    fn summary_pytest_all_passing() {
        let out = lines(&["========= 12 passed in 0.21s ========="]);
        assert_eq!(extract_summary(&out).as_deref(), Some("12 passed"));
    }

    #[test]
    fn summary_vitest() {
        let out = lines(&[" Tests  1 failed | 12 passed (13)"]);
        assert_eq!(
            extract_summary(&out).as_deref(),
            Some("12 passed, 1 failed")
        );
    }

    #[test]
    fn summary_absent_for_unrecognized_output() {
        let out = lines(&["make: *** [all] Error 1"]);
        assert_eq!(extract_summary(&out), None);
        // "passed"/"failed" in ordinary prose must not count.
        let prose = lines(&["the guard failed to trip"]);
        assert_eq!(extract_summary(&prose), None);
    }

    #[test]
    fn parses_rust_panic_as_structured_failure() {
        let failures = parse_test_failures(
            "thread 'parser' panicked at src/parser.rs:42:7:\nassertion failed",
            Path::new("/workspace/project"),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(
            failures[0].location,
            Some(TestSourceLocation {
                path: PathBuf::from("/workspace/project/src/parser.rs"),
                line: 42,
                column: Some(7),
            })
        );
    }

    #[test]
    fn parses_pytest_failure_location_and_message() {
        let failures = parse_test_failures(
            "E   AssertionError: expected 2\ntests/test_math.py:18: in test_add",
            Path::new("/workspace/project"),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].message, "AssertionError: expected 2");
        assert_eq!(failures[0].location.as_ref().unwrap().line, 18);
        assert_eq!(failures[0].location.as_ref().unwrap().column, None);
    }

    #[test]
    fn parses_javascript_stack_frame() {
        let failures = parse_test_failures(
            "AssertionError: expected true\n    at check (/workspace/project/src/a.test.ts:9:13)",
            Path::new("/workspace/project"),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].message, "AssertionError: expected true");
        assert_eq!(failures[0].location.as_ref().unwrap().line, 9);
        assert_eq!(failures[0].location.as_ref().unwrap().column, Some(13));
    }

    #[test]
    fn parses_go_failure_location_relative_to_package() {
        let failures = parse_test_failures(
            "expected 3, got 4\n    calculator_test.go:27: mismatch",
            Path::new("/workspace/project/pkg/calc"),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(
            failures[0].location.as_ref().unwrap().path,
            PathBuf::from("/workspace/project/pkg/calc/calculator_test.go")
        );
        assert_eq!(failures[0].location.as_ref().unwrap().line, 27);
    }

    #[test]
    fn run_line_cap_keeps_tail() {
        let mut state = TestPanelState::default();
        state.start_run("file", "cargo test".into(), "ovim".into());
        let run = state.runs.last_mut().unwrap();
        for i in 0..(MAX_RUN_LINES + 10) {
            run.push_line(format!("line {}", i));
        }
        assert_eq!(run.lines.len(), MAX_RUN_LINES);
        assert_eq!(run.truncated, 10);
        assert_eq!(
            run.lines.last().unwrap(),
            &format!("line {}", MAX_RUN_LINES + 9)
        );
    }

    #[test]
    fn starting_a_run_cancels_the_previous_running_one() {
        let mut state = TestPanelState::default();
        state.start_run("file", "cargo test a".into(), "ovim".into());
        state.start_run("nearest", "cargo test b".into(), "ovim".into());
        assert_eq!(state.runs.len(), 2);
        assert_eq!(state.runs[0].status, TestRunStatus::Cancelled);
        assert_eq!(state.runs[1].status, TestRunStatus::Running);
        assert!(state.open);
    }

    #[test]
    fn closing_the_panel_does_not_cancel_the_running_test() {
        let mut editor = Editor::with_content("");
        editor
            .build
            .test_panel
            .start_run("nearest", "cargo test example".into(), "ovim".into());

        editor.close_test_panel();

        assert!(!editor.is_test_panel_open());
        assert_eq!(
            editor.test_panel().latest().unwrap().status,
            TestRunStatus::Running
        );
    }

    #[test]
    fn run_history_is_capped() {
        let mut state = TestPanelState::default();
        for i in 0..(MAX_RUNS + 5) {
            state.start_run("file", format!("cargo test {}", i), "ovim".into());
        }
        assert_eq!(state.runs.len(), MAX_RUNS);
        assert_eq!(
            state.runs.last().unwrap().command,
            format!("cargo test {}", MAX_RUNS + 4)
        );
    }

    #[test]
    fn format_duration_styles() {
        assert_eq!(format_duration(Duration::from_millis(400)), "0.4s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m 05s");
    }

    #[test]
    fn push_line_strips_ansi_escape_sequences() {
        let mut state = TestPanelState::default();
        state.start_run("file", "cargo test".into(), "ovim".into());
        let run = state.runs.last_mut().unwrap();
        run.push_line("\x1b[32mtest foo ... ok\x1b[0m".into());
        run.push_line("\x1b[1;31mtest result: FAILED. 1 passed; 1 failed; 0 ignored\x1b[0m".into());
        assert_eq!(run.lines[0], "test foo ... ok");
        assert_eq!(
            run.lines[1],
            "test result: FAILED. 1 passed; 1 failed; 0 ignored"
        );
        assert_eq!(
            extract_summary(&run.lines).as_deref(),
            Some("1 passed, 1 failed")
        );
    }

    #[test]
    fn structured_test_envelope_handles_passing_skipped_and_rejects_unrelated_json() {
        let mut editor = Editor::with_content("");
        let unrelated = serde_json::json!({"ok": true});
        assert!(!editor.record_structured_test_run(
            "lens",
            "custom".into(),
            PathBuf::from("/workspace"),
            None,
            Duration::from_millis(12),
            &unrelated,
        ));
        assert!(!editor.is_test_panel_open());

        let passing = serde_json::json!({
            "className": "MathTest",
            "total": 2,
            "passed": 1,
            "failed": 0,
            "skipped": 1,
            "tests": [
                {"methodName": "adds", "status": "passed", "durationMs": 3},
                {"methodName": "slow", "status": "skipped", "durationMs": 0}
            ]
        });
        assert!(editor.record_structured_test_run(
            "lens",
            "▶ Run Tests".into(),
            PathBuf::from("/workspace"),
            Some(Path::new("/workspace/MathTest.kt")),
            Duration::from_millis(15),
            &passing,
        ));
        assert!(editor.is_test_panel_open());
        let run = editor.test_panel().latest().unwrap();
        assert_eq!(run.status, TestRunStatus::Passed);
        assert_eq!(run.summary.as_deref(), Some("1 passed, 1 skipped"));
        assert!(run.failures.is_empty());
    }

    #[test]
    fn structured_test_rows_show_the_method_name_when_display_name_is_null() {
        let envelope = serde_json::json!({
            "total": 2,
            "passed": 1,
            "failed": 1,
            "tests": [
                {
                    "className": "shop.PricingEngineTest",
                    "methodName": "appliesTenPercentDiscount",
                    "displayName": null,
                    "status": "passed",
                    "durationMs": 2
                },
                {
                    "className": "shop.PricingEngineTest",
                    "methodName": "formatsUsdCorrectly",
                    "displayName": "formats USD",
                    "status": "failed",
                    "durationMs": 0
                }
            ]
        });
        let parsed = parse_structured_test_envelope(&envelope, Path::new("/workspace"), None)
            .expect("envelope with a tests array");
        assert_eq!(parsed.lines[0], "✓ appliesTenPercentDiscount (2ms)");
        assert_eq!(parsed.lines[1], "✗ formats USD (0ms)");
        assert_eq!(parsed.lines[2], "  Test failed");
    }

    #[test]
    fn structured_failure_row_drops_the_exception_package() {
        let envelope = serde_json::json!({
            "tests": [{
                "methodName": "appliesTenPercentDiscount",
                "status": "failed",
                "failureClass": "org.opentest4j.AssertionFailedError",
                "failureMessage": "expected: <9000> but was: <0>"
            }]
        });
        let parsed = parse_structured_test_envelope(&envelope, Path::new("/workspace"), None)
            .expect("envelope with a tests array");
        assert_eq!(
            parsed.lines[1],
            "  AssertionFailedError: expected: <9000> but was: <0>"
        );
        assert_eq!(
            parsed.failures[0].message,
            "org.opentest4j.AssertionFailedError: expected: <9000> but was: <0>"
        );
    }

    #[test]
    fn structured_failure_without_a_stack_trace_points_at_the_test() {
        let envelope = serde_json::json!({
            "tests": [{
                "methodName": "appliesTenPercentDiscount",
                "status": "failed",
                "failureMessage": "expected: <9000> but was: <0>",
                "uri": "file:///workspace/src/test/java/shop/PricingTest.java",
                "line": 8
            }]
        });
        let saved_file = Path::new("/workspace/src/main/java/shop/Pricing.java");
        let parsed =
            parse_structured_test_envelope(&envelope, Path::new("/workspace"), Some(saved_file))
                .expect("envelope with a tests array");

        let location = parsed.failures[0].location.as_ref().expect("a location");
        assert_eq!(
            location.path,
            Path::new("/workspace/src/test/java/shop/PricingTest.java")
        );
        assert_eq!(location.line, 9);
    }
}
