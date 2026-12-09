//! Right-side test panel rendering.
//!
//! Shown when the test panel is open (`<Space>tt` / auto-opened by a test
//! run). The header row has a Watch button and a Close button. Below it the
//! panel displays the latest run with live streaming output, plus a one-line
//! summary per previous run.

use ovim_core::editor::{TestPanelButton, TestRun, TestRunStatus};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use crate::editor::Editor;

mod colors {
    use ratatui::style::Color;

    pub const PASS: Color = Color::Rgb(166, 227, 161); // Green
    pub const FAIL: Color = Color::Rgb(243, 139, 168); // Red
    pub const RUNNING: Color = Color::Rgb(249, 226, 175); // Yellow
    pub const CANCELLED: Color = Color::Rgb(108, 112, 134); // Overlay0
    pub const TEXT: Color = Color::Rgb(205, 214, 244);
    pub const DIM: Color = Color::Rgb(127, 132, 156); // Overlay1
    pub const BORDER: Color = Color::DarkGray;
    pub const KEY: Color = Color::White;
    pub const BUTTON: Color = Color::Rgb(49, 50, 68); // Surface0
    pub const BUTTON_HOVER: Color = Color::Rgb(88, 91, 112); // Surface2
    pub const WATCH_ON: Color = Color::Rgb(38, 66, 59);
}

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Rows a panel needs before one of them goes to the key hints.
const MIN_ROWS_FOR_KEY_HINTS: u16 = 10;

pub fn render_test_panel(frame: &mut Frame, editor: &mut Editor, area: Rect) {
    editor.render_cache.test_panel_buttons.clear();
    let block = Block::default()
        .borders(Borders::LEFT)
        .border_style(Style::default().fg(colors::BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 4 || inner.height < 2 {
        return;
    }

    let header = Rect::new(inner.x, inner.y, inner.width, 1);
    let buttons = header_buttons(
        header,
        editor.options.test_watch,
        editor.render_cache.hovered_test_panel_button,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            " Tests",
            Style::default()
                .fg(colors::TEXT)
                .add_modifier(Modifier::BOLD),
        )),
        header,
    );
    for button in &buttons {
        frame.render_widget(
            Paragraph::new(Span::styled(button.label, button.style)),
            button.area,
        );
    }
    editor.render_cache.test_panel_buttons = buttons
        .iter()
        .map(|button| {
            (
                crate::key_convert::convert_ratatui_rect(button.area),
                button.kind,
            )
        })
        .collect();

    let mut body = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    let panel = editor.test_panel();
    let lines = match panel.latest() {
        Some(latest) => {
            if inner.height >= MIN_ROWS_FOR_KEY_HINTS {
                body.height -= 1;
                frame.render_widget(
                    Paragraph::new(key_hints(body.width)),
                    Rect::new(body.x, body.y + body.height, body.width, 1),
                );
            }
            run_lines(panel.runs.as_slice(), latest, body.height as usize)
        }
        None => empty_state_lines(),
    };
    frame.render_widget(Paragraph::new(lines), body);
}

/// A header button: its cells, text and colours.
struct HeaderButton {
    kind: TestPanelButton,
    area: Rect,
    label: &'static str,
    style: Style,
}

/// The Watch and Close buttons, right-aligned in the header row. A narrow
/// panel shows Watch as its dot alone, then drops it; Close goes last.
fn header_buttons(
    header: Rect,
    watch_on: bool,
    hovered: Option<TestPanelButton>,
) -> Vec<HeaderButton> {
    const TITLE_WIDTH: u16 = 6; // " Tests"
    const CLOSE: &str = " ✕ ";
    let width = |label: &str| Span::raw(label).width() as u16;
    let (watch_full, watch_short) = if watch_on {
        (" ● watch on ", " ● ")
    } else {
        (" ○ watch off ", " ○ ")
    };
    let close_width = width(CLOSE);
    let room_left_of_close = header.width.saturating_sub(close_width + 1);
    let watch = [watch_full, watch_short]
        .into_iter()
        .find(|label| TITLE_WIDTH + 1 + width(label) <= room_left_of_close)
        .or_else(|| (width(watch_short) <= room_left_of_close).then_some(watch_short));

    let style = |kind: TestPanelButton| {
        let is_hovered = hovered == Some(kind);
        match kind {
            TestPanelButton::Watch if watch_on => Style::default()
                .fg(colors::PASS)
                .bg(if is_hovered {
                    colors::BUTTON_HOVER
                } else {
                    colors::WATCH_ON
                })
                .add_modifier(Modifier::BOLD),
            TestPanelButton::Close if is_hovered => {
                Style::default().fg(colors::FAIL).bg(colors::BUTTON_HOVER)
            }
            _ if is_hovered => Style::default().fg(colors::TEXT).bg(colors::BUTTON_HOVER),
            _ => Style::default().fg(colors::DIM).bg(colors::BUTTON),
        }
    };

    let mut buttons = Vec::new();
    let close_x = header.x + header.width - close_width;
    if let Some(label) = watch {
        let watch_width = width(label);
        buttons.push(HeaderButton {
            kind: TestPanelButton::Watch,
            area: Rect::new(close_x - 1 - watch_width, header.y, watch_width, 1),
            label,
            style: style(TestPanelButton::Watch),
        });
    }
    buttons.push(HeaderButton {
        kind: TestPanelButton::Close,
        area: Rect::new(close_x, header.y, close_width, 1),
        label: CLOSE,
        style: style(TestPanelButton::Close),
    });
    buttons
}

/// The keys that act on the panel, as many as fit in `width` columns.
fn key_hints(width: u16) -> Line<'static> {
    const HINTS: [(&str, &str); 3] = [
        ("<Space>tt", "close"),
        ("<Space>tw", "watch"),
        ("<Space>tl", "rerun"),
    ];
    let key = Style::default().fg(colors::TEXT);
    let label = Style::default().fg(colors::DIM);
    let mut spans = vec![Span::raw(" ")];
    let mut used = 1;
    for (index, (keys, what)) in HINTS.iter().enumerate() {
        let separator = if index == 0 { "" } else { " · " };
        let needed = separator.chars().count() + keys.len() + 1 + what.len();
        if used + needed > width as usize {
            break;
        }
        used += needed;
        spans.push(Span::styled(separator, label));
        spans.push(Span::styled(*keys, key));
        spans.push(Span::styled(format!(" {what}"), label));
    }
    Line::from(spans)
}

/// Keybinding cheat sheet shown before any test has run.
fn empty_state_lines() -> Vec<Line<'static>> {
    let key = Style::default()
        .fg(colors::KEY)
        .add_modifier(Modifier::BOLD);
    let label = Style::default().fg(colors::DIM);
    let bindings: &[(&str, &str)] = &[
        ("<Space>tn", "run nearest test"),
        ("<Space>tf", "run this file's tests"),
        ("<Space>ta", "run the whole suite"),
        ("<Space>tl", "re-run the last test"),
        ("<Space>tv", "jump to the last-run test"),
        ("<Space>to", "raw output in a buffer"),
        ("<Space>tw", "watch: run tests on save"),
        ("<Space>tt", "close this panel"),
    ];

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            " No test runs yet",
            Style::default().fg(colors::TEXT),
        )),
        Line::from(""),
    ];
    for (keys, what) in bindings {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!("{:<10}", keys), key),
            Span::raw("  "),
            Span::styled(*what, label),
        ]));
    }
    lines
}

fn status_parts(run: &TestRun) -> (String, Color, &'static str) {
    match run.status {
        TestRunStatus::Running => {
            let frame_idx = (run.started.elapsed().as_millis() / 100) as usize % SPINNER.len();
            (SPINNER[frame_idx].to_string(), colors::RUNNING, "running")
        }
        TestRunStatus::Passed => ("✓".to_string(), colors::PASS, "passed"),
        TestRunStatus::Failed => ("✗".to_string(), colors::FAIL, "failed"),
        TestRunStatus::Cancelled => ("⊘".to_string(), colors::CANCELLED, "superseded"),
    }
}

/// Header, command, directory and (when there is one) the first failure of
/// the latest run.
fn latest_run_lines(latest: &TestRun) -> Vec<Line<'_>> {
    let mut lines: Vec<Line> = Vec::new();

    // Latest run header: status, command, directory.
    let (icon, color, verb) = status_parts(latest);
    let elapsed = ovim_core::editor::format_duration(latest.elapsed());
    let mut headline = vec![
        Span::raw(" "),
        Span::styled(
            icon,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} {} · {}", latest.scope_label, verb, elapsed),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(summary) = &latest.summary {
        headline.push(Span::styled(
            format!(" · {}", summary),
            Style::default().fg(colors::TEXT),
        ));
    }
    lines.push(Line::from(headline));
    lines.push(Line::from(Span::styled(
        format!(" $ {}", latest.command),
        Style::default().fg(colors::DIM),
    )));
    lines.push(Line::from(Span::styled(
        format!(" in {}", latest.dir_name),
        Style::default().fg(colors::DIM),
    )));
    lines.push(Line::from(""));

    // Keep the actionable failure visible even when the raw output tail has
    // scrolled past the assertion and stack trace.
    if let Some(failure) = latest.failures.first() {
        if let Some(location) = &failure.location {
            let column = location
                .column
                .map(|column| format!(":{column}"))
                .unwrap_or_default();
            lines.push(Line::from(Span::styled(
                format!(
                    " {}:{}{}",
                    path_inside(&location.path, &latest.cwd).display(),
                    location.line,
                    column
                ),
                Style::default()
                    .fg(colors::FAIL)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        if !failure.message.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(" {}", without_exception_package(&failure.message)),
                Style::default().fg(colors::TEXT),
            )));
        }
        lines.push(Line::from(Span::styled(
            " :cfirst opens failure · :cn next",
            Style::default().fg(colors::DIM),
        )));
        lines.push(Line::from(""));
    }

    lines
}

/// `path` relative to the directory the run started in. The panel is narrow,
/// so a path inside the project is shown without the project's own path.
fn path_inside<'a>(path: &'a std::path::Path, cwd: &std::path::Path) -> &'a std::path::Path {
    path.strip_prefix(cwd).unwrap_or(path)
}

/// `org.opentest4j.AssertionFailedError: expected 1` without the package of
/// the exception. A message that does not start with a qualified class name
/// is returned as it is.
fn without_exception_package(message: &str) -> &str {
    let class = message.split(": ").next().unwrap_or(message);
    let is_qualified_name = class.contains('.')
        && class
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '$'));
    match class.rfind('.') {
        Some(dot) if is_qualified_name && dot + 1 < class.len() => &message[dot + 1..],
        _ => message,
    }
}

/// Output lines the panel keeps in view for the latest run, however long the
/// history above it is.
const MIN_OUTPUT_ROWS: usize = 3;

fn history_line<'a>(run: &'a TestRun) -> Line<'a> {
    let (icon, color, verb) = status_parts(run);
    let detail = run
        .summary
        .clone()
        .unwrap_or_else(|| ovim_core::editor::format_duration(run.elapsed()));
    Line::from(vec![
        Span::raw(" "),
        Span::styled(icon, Style::default().fg(color)),
        Span::styled(
            format!(" {} {} · {}", run.scope_label, verb, detail),
            Style::default().fg(colors::DIM),
        ),
    ])
}

fn run_lines<'a>(runs: &'a [TestRun], latest: &'a TestRun, height: usize) -> Vec<Line<'a>> {
    let latest_block = latest_run_lines(latest);

    // Previous runs, one summary line each (oldest first), dimmed. The latest
    // run and the start of its output matter more than old history, so the
    // history only gets the rows they leave and shows its newest runs.
    let previous = &runs[..runs.len().saturating_sub(1)];
    let history_room = height
        .saturating_sub(latest_block.len() + MIN_OUTPUT_ROWS)
        .saturating_sub(usize::from(!previous.is_empty()));
    let (hidden, shown) = if previous.len() <= history_room {
        (0, previous)
    } else {
        // One row of the room goes to the "earlier runs" marker.
        let keep = history_room.saturating_sub(1);
        (previous.len() - keep, &previous[previous.len() - keep..])
    };
    let mut lines: Vec<Line> = Vec::new();
    if hidden > 0 {
        lines.push(Line::from(Span::styled(
            format!(" … {hidden} earlier runs"),
            Style::default()
                .fg(colors::DIM)
                .add_modifier(Modifier::ITALIC),
        )));
    }
    lines.extend(shown.iter().map(history_line));
    if !lines.is_empty() {
        lines.push(Line::from(""));
    }
    lines.extend(latest_block);

    // Output tail fills the rest.
    let used = lines.len();
    let budget = height.saturating_sub(used);
    let start = latest.lines.len().saturating_sub(budget);
    if latest.truncated > 0 || start > 0 {
        // One slot spent on the elision marker keeps the tail honest.
        let start = latest.lines.len().saturating_sub(budget.saturating_sub(1));
        lines.push(Line::from(Span::styled(
            format!(" … {} earlier lines", latest.truncated + start),
            Style::default()
                .fg(colors::DIM)
                .add_modifier(Modifier::ITALIC),
        )));
        for text in &latest.lines[start..] {
            lines.push(output_line(text));
        }
    } else {
        for text in &latest.lines[start..] {
            lines.push(output_line(text));
        }
    }

    lines
}

/// Tab stops of the output tail (`go test` indents with tabs).
const OUTPUT_TAB_WIDTH: usize = 4;

/// Colorizes a single output line by rough pass/fail signal words. Tabs are
/// expanded (a tab cell draws as nothing) and control characters made visible.
fn output_line(text: &str) -> Line<'static> {
    let trimmed = text.trim_start();
    let style = if trimmed.contains("FAILED")
        || trimmed.contains("--- FAIL")
        || trimmed.starts_with("FAIL")
        || trimmed.starts_with("error")
        || trimmed.contains("panicked at")
        || trimmed.starts_with("✗")
    {
        Style::default().fg(colors::FAIL)
    } else if trimmed.ends_with("... ok")
        || trimmed.contains("test result: ok")
        || trimmed.contains("--- PASS")
        || trimmed.starts_with("ok ")
        || trimmed.starts_with("PASS")
        || trimmed.starts_with("✓")
        || (trimmed.contains("passed") && !trimmed.contains("failed"))
    {
        Style::default().fg(colors::PASS)
    } else if trimmed.starts_with("warning") {
        Style::default().fg(colors::RUNNING)
    } else {
        Style::default().fg(colors::TEXT)
    };
    Line::from(Span::styled(
        super::helpers::expand_tabs(text, OUTPUT_TAB_WIDTH),
        style,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn run(label: &'static str, status: TestRunStatus, lines: &[&str]) -> TestRun {
        TestRun {
            scope_label: label,
            command: "cargo test".to_string(),
            dir_name: "ovim".to_string(),
            cwd: "/tmp".into(),
            status,
            lines: lines.iter().map(|line| line.to_string()).collect(),
            truncated: 0,
            started: Instant::now(),
            duration: Some(std::time::Duration::from_secs(1)),
            summary: Some("3 passed".to_string()),
            failures: Vec::new(),
        }
    }

    fn text(line: &Line) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// Ten earlier runs used to fill a short panel, pushing the latest run and
    /// its output off the bottom.
    #[test]
    fn a_long_history_never_pushes_the_latest_run_off_the_panel() {
        let output: Vec<String> = (0..40).map(|n| format!("line {n}")).collect();
        let output: Vec<&str> = output.iter().map(String::as_str).collect();
        let mut runs: Vec<TestRun> = (0..10)
            .map(|n| {
                let mut earlier = run("suite", TestRunStatus::Passed, &[]);
                earlier.summary = Some(format!("{n} passed"));
                earlier
            })
            .collect();
        runs.push(run("file", TestRunStatus::Failed, &output));
        let latest = runs.last().unwrap().clone();

        for height in [8usize, 12, 16, 24, 40] {
            let lines = run_lines(&runs, &latest, height);
            let rows: Vec<String> = lines.iter().take(height).map(text).collect();
            assert!(
                rows.iter().any(|row| row.contains("file failed")),
                "{height} rows lost the latest run:\n{}",
                rows.join("\n")
            );
            assert!(
                rows.iter().any(|row| row.contains("line 39")),
                "{height} rows lost the end of the output:\n{}",
                rows.join("\n")
            );
            assert!(lines.len() <= height, "{height} rows got {}", lines.len());
        }
        // With room to spare every earlier run is listed, newest last.
        let rows: Vec<String> = run_lines(&runs, &latest, 60).iter().map(text).collect();
        assert!(rows.iter().any(|row| row.contains("0 passed")));
        assert!(!rows.iter().any(|row| row.contains("earlier runs")));
        // In a short panel the newest earlier runs are the ones kept.
        let rows: Vec<String> = run_lines(&runs, &latest, 14).iter().map(text).collect();
        assert!(rows.iter().any(|row| row.contains("9 passed")), "{rows:#?}");
        assert!(
            rows.iter().any(|row| row.contains("earlier runs")),
            "{rows:#?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains(" 0 passed")),
            "{rows:#?}"
        );
    }

    /// A tab cell draws as nothing, gluing indented test output together.
    #[test]
    fn output_tabs_are_expanded_to_tab_stops() {
        assert_eq!(
            text(&output_line("\t--- FAIL: TestX (0.00s)")),
            "    --- FAIL: TestX (0.00s)"
        );
        assert_eq!(text(&output_line("ab\tc")), "ab  c");
        assert_eq!(text(&output_line("plain")), "plain");
    }

    #[test]
    fn failure_header_shows_a_project_relative_path_and_a_short_exception() {
        use ovim_core::editor::{TestFailure, TestSourceLocation};

        let mut failed = run("impacted", TestRunStatus::Failed, &[]);
        failed.cwd = "/work/shop".into();
        failed.failures = vec![TestFailure {
            test_name: Some("shop.PricingTest.discount".to_string()),
            message: "org.opentest4j.AssertionFailedError: expected: <9000> but was: <0>"
                .to_string(),
            location: Some(TestSourceLocation {
                path: "/work/shop/src/test/java/shop/PricingTest.java".into(),
                line: 11,
                column: None,
            }),
            frames: Vec::new(),
        }];

        let lines: Vec<String> = latest_run_lines(&failed).iter().map(text).collect();

        assert!(lines.contains(&" src/test/java/shop/PricingTest.java:11".to_string()));
        assert!(lines.contains(&" AssertionFailedError: expected: <9000> but was: <0>".to_string()));
    }

    fn header(width: u16) -> Rect {
        Rect::new(50, 0, width, 1)
    }

    #[test]
    fn the_header_has_a_watch_button_and_a_close_button_at_its_right_edge() {
        let buttons = header_buttons(header(40), false, None);

        let kinds: Vec<TestPanelButton> = buttons.iter().map(|button| button.kind).collect();
        assert_eq!(kinds, [TestPanelButton::Watch, TestPanelButton::Close]);
        assert_eq!(buttons[0].label, " ○ watch off ");
        assert_eq!(buttons[1].label, " ✕ ");
        // Close ends at the last column, Watch sits one column left of it.
        assert_eq!(buttons[1].area.x + buttons[1].area.width, 90);
        assert_eq!(
            buttons[0].area.x + buttons[0].area.width + 1,
            buttons[1].area.x
        );
        assert_eq!(
            header_buttons(header(40), true, None)[0].label,
            " ● watch on "
        );
    }

    #[test]
    fn a_narrow_header_keeps_the_close_button_and_shortens_watch() {
        let short = header_buttons(header(16), true, None);
        assert_eq!(short[0].label, " ● ");
        assert_eq!(short[1].kind, TestPanelButton::Close);

        let closest = header_buttons(header(5), true, None);
        assert_eq!(closest.len(), 1);
        assert_eq!(closest[0].kind, TestPanelButton::Close);
        assert_eq!(closest[0].area.x + closest[0].area.width, 55);
    }

    #[test]
    fn key_hints_show_the_keys_that_fit() {
        assert_eq!(
            text(&key_hints(60)),
            " <Space>tt close · <Space>tw watch · <Space>tl rerun"
        );
        assert_eq!(text(&key_hints(40)), " <Space>tt close · <Space>tw watch");
        assert_eq!(text(&key_hints(20)), " <Space>tt close");
    }

    #[test]
    fn a_message_without_a_qualified_class_name_is_shown_whole() {
        assert_eq!(
            without_exception_package("expected 1.5 but was: 2.5"),
            "expected 1.5 but was: 2.5"
        );
        assert_eq!(without_exception_package("Test failed"), "Test failed");
    }
}
