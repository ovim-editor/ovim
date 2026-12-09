//! The diff review keeps the heading of the file being read at the top of the
//! window once it has scrolled away.

use crate::helpers;
use git2::{IndexAddOption, Repository, Signature};
use helpers::EditorTest;
use ovim::ui::Renderer;
use ratatui::{backend::TestBackend, Terminal};
use std::fs;
use std::path::Path;

const LINES: usize = 60;

fn commit_all(repo: &Repository, message: &str) {
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"].iter(), IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = Signature::now("Ovim", "ovim@example.com").unwrap();
    let parent = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )
    .unwrap();
}

/// Lines longer than a file heading, so a heading drawn over one has
/// something to cover.
fn body(tag: &str) -> String {
    (0..LINES)
        .map(|line| format!("{tag} {line} {}\n", "x".repeat(30)))
        .collect()
}

/// Two files, each rewritten top to bottom, so both hunks are far taller than
/// the window.
fn open_review() -> (tempfile::TempDir, EditorTest) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let repo = Repository::init(&root).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    fs::write(root.join("first.txt"), body("old first")).unwrap();
    fs::write(root.join("second.txt"), body("old second")).unwrap();
    commit_all(&repo, "base");
    fs::write(root.join("first.txt"), body("new first")).unwrap();
    fs::write(root.join("second.txt"), body("new second")).unwrap();

    let mut test = EditorTest::new("");
    test.editor
        .open_file(Path::new(&root.join("first.txt")))
        .unwrap();
    test.settle_git();
    test.editor.open_diff_review(Some("HEAD")).unwrap();
    (dir, test)
}

fn line_containing(test: &EditorTest, needle: &str) -> usize {
    let buffer = test.editor.buffer();
    (0..buffer.line_count())
        .find(|&index| {
            buffer
                .line_text(index)
                .is_some_and(|text| text.contains(needle))
        })
        .unwrap_or_else(|| panic!("no line containing {needle:?} in review"))
}

fn draw(test: &mut EditorTest, terminal: &mut Terminal<TestBackend>) {
    terminal
        .draw(|frame| Renderer::render_to_frame(frame, &mut test.editor, &mut Default::default()))
        .unwrap();
}

/// Text of one row of the buffer area.
fn row_text(test: &EditorTest, terminal: &Terminal<TestBackend>, row: u16) -> String {
    let area = test.editor.render_cache.last_buffer_area.unwrap();
    (area.x..area.x + area.width)
        .map(|x| terminal.backend().buffer()[(x, area.y + row)].symbol())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_heading_of_the_file_being_read_is_pinned_in_both_layouts() {
    for layout in ["split", "unified"] {
        let (_dir, mut test) = open_review();
        test.command(&format!("GitDiffLayout {layout}"));
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        draw(&mut test, &mut terminal);

        // At the top nothing has scrolled away, so nothing is pinned.
        assert_eq!(test.editor.scroll_offset(), 0, "{layout}");
        assert!(
            test.editor
                .diff_review()
                .unwrap()
                .sticky_heading(0)
                .is_none(),
            "{layout}"
        );

        // Deep inside the first file its heading rides on the first row.
        let inside_first = line_containing(&test, "new first 40");
        test.keys(&format!("{}G", inside_first + 1));
        draw(&mut test, &mut terminal);
        let top = test.editor.scroll_offset();
        let review = test.editor.diff_review().unwrap();
        let heading = review.sticky_heading(top).expect("pinned heading");
        assert!(heading.line < top, "{layout}");
        assert!(heading.text.contains("first.txt"), "{layout}: {heading:?}");
        let pinned = row_text(&test, &terminal, 0);
        assert!(pinned.contains("first.txt"), "{layout}: {pinned:?}");
        // Nothing of the line underneath shows past the end of the heading.
        let covered = test.editor.buffer().line_text(top).unwrap().to_string();
        assert!(
            covered.trim_end().len() > heading.text.trim_end().len() || layout == "split",
            "{layout}: the covered line must be the longer one"
        );
        assert_eq!(pinned.trim_end(), heading.text.trim_end(), "{layout}");
        // The row below is still the review's own content.
        let below = test.editor.buffer().line_text(top + 1).unwrap().to_string();
        assert!(
            row_text(&test, &terminal, 1).contains(below.trim()),
            "{layout}: {below:?}"
        );

        // The second file takes the slot over.
        let inside_second = line_containing(&test, "new second 40");
        test.keys(&format!("{}G", inside_second + 1));
        draw(&mut test, &mut terminal);
        let pinned = row_text(&test, &terminal, 0);
        assert!(pinned.contains("second.txt"), "{layout}: {pinned:?}");
        assert!(!pinned.contains("first.txt"), "{layout}: {pinned:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_pinned_heading_never_covers_the_cursor_line() {
    let (_dir, mut test) = open_review();
    test.editor.options.scrolloff = 0;
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    draw(&mut test, &mut terminal);
    let inside = line_containing(&test, "new first 40");
    test.set_cursor(inside, 0);
    test.keys("zt");
    draw(&mut test, &mut terminal);
    assert_eq!(test.editor.scroll_offset(), inside);
    assert!(test
        .editor
        .diff_review()
        .unwrap()
        .sticky_heading(inside)
        .is_some());
    let top = row_text(&test, &terminal, 0);
    assert!(top.contains("new first 40"), "{top:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_comment_row_keeps_the_heading_of_its_file() {
    let (_dir, mut test) = open_review();
    test.editor
        .add_diff_comment("first.txt", 41, "new", false, "why?")
        .unwrap();
    let comment = line_containing(&test, "why?");
    let review = test.editor.diff_review().unwrap();
    let heading = review.sticky_heading(comment).expect("pinned heading");
    assert!(heading.text.contains("first.txt"), "{heading:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn nothing_is_pinned_outside_a_file() {
    let (_dir, test) = open_review();
    let review = test.editor.diff_review().unwrap();
    let last = test.editor.buffer().line_count() - 1;
    // The footer below the last file belongs to no file.
    assert!(review.sticky_heading(last).is_none());
    // A heading at the top of the window is already visible.
    let heading = review
        .sticky_heading(line_containing(&test, "new second 40"))
        .unwrap()
        .line;
    assert!(review.sticky_heading(heading).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn clicking_the_pinned_checkbox_checks_that_file() {
    use ovim::editor::handle_mouse_event;
    use ovim_core::{MouseButton, MouseEvent, MouseEventKind};

    let (_dir, mut test) = open_review();
    test.command("GitDiffLayout unified");
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    draw(&mut test, &mut terminal);
    let inside = line_containing(&test, "new first 40");
    test.keys(&format!("{}G", inside + 1));
    draw(&mut test, &mut terminal);

    let area = test.editor.render_cache.last_buffer_area.unwrap();
    let pinned = row_text(&test, &terminal, 0);
    let checkbox = pinned.find("[ ]").expect("pinned checkbox") as u16;
    let click = |column| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        row: area.y,
        column,
    };

    // The file name is not a button: the click falls through to the line.
    handle_mouse_event(&mut test.editor, click(area.x + 12)).unwrap();
    assert!(test.editor.diff_review().unwrap().checked_items.is_empty());

    test.keys(&format!("{}G", inside + 1));
    draw(&mut test, &mut terminal);
    handle_mouse_event(&mut test.editor, click(area.x + checkbox + 1)).unwrap();
    let checked = &test.editor.diff_review().unwrap().checked_items;
    assert!(checked.contains("file:first.txt"), "{checked:?}");
}
