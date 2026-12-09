use ovim::editor::{handle_mouse_event, Editor, InputHandler};
use ovim::ui::Renderer;
use ovim_core::editor::TestPanelButton;
use ovim_core::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn press(editor: &mut Editor, keys: &str) {
    for key in keys.chars() {
        InputHandler::handle_key_event(editor, KeyEvent::new(KeyCode::Char(key), Modifiers::NONE))
            .unwrap();
    }
}

fn escape(editor: &mut Editor) {
    InputHandler::handle_key_event(editor, KeyEvent::new(KeyCode::Esc, Modifiers::NONE)).unwrap();
}

/// Draws one 120x30 frame and returns its rows as text.
fn render(editor: &mut Editor) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let mut cache = Default::default();
    terminal
        .draw(|frame| Renderer::render_to_frame(frame, editor, &mut cache))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|row| {
            (0..buffer.area.width)
                .map(|column| buffer[(column, row)].symbol())
                .collect()
        })
        .collect()
}

/// Clicks the middle cell of a header button of the frame drawn last.
fn click(editor: &mut Editor, button: TestPanelButton) {
    let (area, _) = editor
        .render_cache
        .test_panel_buttons
        .iter()
        .find(|(_, kind)| *kind == button)
        .copied()
        .expect("the header draws the button");
    handle_mouse_event(
        editor,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: area.x + area.width / 2,
            row: area.y,
        },
    )
    .unwrap();
}

/// Escape is part of ordinary editing, so it must not take the panel away.
#[test]
fn escape_leaves_the_test_panel_open() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();

    escape(&mut editor);
    press(&mut editor, "g");
    escape(&mut editor);

    assert!(editor.is_test_panel_open());
    assert!(editor.input_state().is_normal());
}

#[test]
fn space_t_t_closes_the_test_panel_and_opens_it_again() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();

    press(&mut editor, " tt");
    assert!(!editor.is_test_panel_open());

    press(&mut editor, " tt");
    assert!(editor.is_test_panel_open());
}

#[test]
fn space_t_w_turns_test_watch_on_and_off() {
    let mut editor = Editor::with_content("fn main() {}\n");

    press(&mut editor, " tw");
    assert!(editor.options.test_watch);
    assert_eq!(
        editor.status_message(),
        "Test watch on: impacted tests run when you save"
    );

    press(&mut editor, " tw");
    assert!(!editor.options.test_watch);
    assert_eq!(editor.status_message(), "Test watch off");
}

#[test]
fn the_panel_header_shows_the_watch_state_and_a_close_button() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();

    let header = render(&mut editor).remove(0);
    assert!(header.contains("Tests"), "{header}");
    assert!(header.contains("○ watch off"), "{header}");
    assert!(header.trim_end().ends_with('✕'), "{header}");

    press(&mut editor, " tw");
    let header = render(&mut editor).remove(0);
    assert!(header.contains("● watch on"), "{header}");
}

#[test]
fn the_empty_panel_lists_the_keys_that_close_it_and_watch() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();

    let rows = render(&mut editor).join("\n");

    assert!(rows.contains("<Space>tt   close this panel"), "{rows}");
    assert!(
        rows.contains("<Space>tw   watch: run tests on save"),
        "{rows}"
    );
    assert!(!rows.contains("<Esc>"), "{rows}");
}

#[test]
fn clicking_watch_in_the_header_toggles_test_watch() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();
    render(&mut editor);

    click(&mut editor, TestPanelButton::Watch);

    assert!(editor.options.test_watch);
    assert!(editor.is_test_panel_open());
    assert!(render(&mut editor)[0].contains("● watch on"));
}

#[test]
fn clicking_close_in_the_header_closes_the_panel() {
    let mut editor = Editor::with_content("fn main() {}\n");
    editor.toggle_test_panel();
    render(&mut editor);

    click(&mut editor, TestPanelButton::Close);

    assert!(!editor.is_test_panel_open());
    assert!(!render(&mut editor)[0].contains("Tests"));
}

#[test]
fn escape_dismisses_a_passive_or_focused_console_and_preserves_history() {
    for focused in [false, true] {
        let mut editor = Editor::with_content("hello");
        editor.run_console_mut().start_run(
            "example".into(),
            ovim_core::launch::LaunchMode::Run,
            "/tmp".into(),
        );
        if focused {
            editor.focus_run_console();
        }
        escape(&mut editor);
        assert!(!editor.run_console().open);
        assert_eq!(editor.mode(), ovim_core::mode::Mode::Normal);
        assert_eq!(editor.run_console().runs.len(), 1);
    }
}
