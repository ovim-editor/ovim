//! Showing `:help` pages: read-only markdown buffers in a help tab.

use super::Editor;
use crate::buffer::Buffer;
use crate::help;
use crate::unicode::GraphemeCol;

/// Help buffers carry this path prefix; the `.md` extension after it gives
/// them markdown highlighting.
const HELP_PATH_PREFIX: &str = "[help]/";

impl Editor {
    /// True when the current buffer is a `:help` page.
    pub fn is_help_buffer(&self) -> bool {
        let buffer = self.buffer();
        buffer.is_scratch()
            && buffer
                .file_path()
                .is_some_and(|path| path.contains(HELP_PATH_PREFIX))
    }

    /// `:help {topic}`: shows the page the topic resolves to with the cursor on
    /// the matching line. Reuses the window when help is already showing,
    /// otherwise opens a help tab.
    pub fn open_help(&mut self, topic: &str) -> Result<(), String> {
        let location = help::resolve(topic).ok_or_else(|| {
            format!(
                "E149: Sorry, no help for {}; :help lists the topics",
                topic.trim()
            )
        })?;
        let (name, text) = match location.page {
            Some(name) => {
                let page = help::page(name).expect("resolve returns known pages");
                (page.name, page.text.to_string())
            }
            None => ("help", self.help_index()),
        };
        let line = help::find_line(&text, &location.needle).unwrap_or(0);
        self.show_help_page(name, &text, line);
        Ok(())
    }

    /// `K` in a help page: follow the link, code span or word at the cursor.
    pub fn follow_help_topic_at_cursor(&mut self) {
        let line = self.buffer().cursor().line();
        let text = self
            .buffer()
            .line_text(line)
            .map(|text| text.to_string())
            .unwrap_or_default();
        let col = crate::unicode::grapheme_to_char_col(&text, self.buffer().cursor().col()).0;
        let Some(topic) = help::topic_at(&text, col) else {
            self.set_status_message("No help topic under the cursor");
            return;
        };
        if let Err(message) = self.open_help(&topic) {
            self.set_status_message(message);
        }
    }

    fn help_index(&mut self) -> String {
        let values: Vec<(&str, Option<String>)> = help::OPTIONS
            .iter()
            .map(|option| {
                (
                    option.name,
                    crate::commands::option_value(self, option.name),
                )
            })
            .collect();
        help::index(|name| {
            values
                .iter()
                .find(|(option, _)| *option == name)
                .and_then(|(_, value)| value.clone())
        })
    }

    fn show_help_page(&mut self, name: &str, text: &str, line: usize) {
        let mut buffer = Buffer::new_from_str(text);
        buffer.set_scratch(true);
        buffer.set_read_only(true);
        buffer.set_modifiable(false);
        buffer.set_display_name(format!("help: {name}"));
        buffer.set_file_path(format!("{HELP_PATH_PREFIX}{name}.md"));
        if self.is_help_buffer() {
            self.add_buffer(buffer);
        } else {
            self.clear_definition_returns();
            self.sync_current_tab_buffer();
            let index = self.push_buffer(buffer);
            self.tab_page_manager.new_tab();
            let id = self.buffers[index].id();
            self.tab_page_manager.current_tab_mut().set_buffer_id(id);
            self.current_buffer_index = index;
            self.clear_lsp_state();
        }
        self.lsp.state.needs_lsp_init = false;
        self.buffer_mut()
            .cursor_mut()
            .set_position(line, GraphemeCol(0));
        self.move_cursor_line_to_top_with_offset(0);
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use crate::commands::execute_command;
    use crate::editor::Editor;

    fn current_line(editor: &Editor) -> String {
        let line = editor.buffer().cursor().line();
        editor.buffer().line_text(line).unwrap().to_string()
    }

    #[test]
    fn help_opens_a_tab_on_the_topic_and_reuses_it() {
        let mut editor = Editor::with_content("text\n");
        let tabs = editor.tab_count();
        execute_command(&mut editor, "help wrap");
        assert!(editor.is_help_buffer());
        assert!(editor.buffer().is_read_only());
        assert_eq!(editor.tab_count(), tabs + 1);
        assert_eq!(current_line(&editor), "## Wrap");

        execute_command(&mut editor, "help :GitDiff");
        assert_eq!(editor.tab_count(), tabs + 1, "help reuses its tab");
        assert!(current_line(&editor).contains("`:GitDiff"));
    }

    #[test]
    fn help_index_lists_options_with_their_current_values() {
        let mut editor = Editor::with_content("text\n");
        execute_command(&mut editor, "set signbase=head");
        execute_command(&mut editor, "set nowrap");
        execute_command(&mut editor, "help");
        let text = editor.buffer().rope().to_string();
        let row = |name: &str| {
            text.lines()
                .find(|line| line.starts_with(&format!("{name} ")))
                .unwrap_or_else(|| panic!("no row for {name}"))
                .to_string()
        };
        assert!(row("signbase").contains("signbase=head"));
        assert!(row("wrap").contains("nowrap"));
        assert!(row("tabstop").contains("tabstop=4"));
    }

    #[test]
    fn k_follows_the_topic_under_the_cursor() {
        let mut editor = Editor::with_content("text\n");
        execute_command(&mut editor, "help");
        let row = editor
            .buffer()
            .rope()
            .to_string()
            .lines()
            .position(|line| line.starts_with("signbase "))
            .unwrap();
        editor
            .buffer_mut()
            .cursor_mut()
            .set_position(row, crate::unicode::GraphemeCol(2));
        editor.follow_help_topic_at_cursor();
        assert_eq!(current_line(&editor), "### Git signs");
    }

    #[test]
    fn unknown_topics_report_e149() {
        let mut editor = Editor::with_content("text\n");
        let result = execute_command(&mut editor, "help no-such-topic-anywhere");
        assert!(
            matches!(result, crate::command_result::CommandResult::Error(e) if e.error.starts_with("E149"))
        );
        assert!(!editor.is_help_buffer());
    }
}
