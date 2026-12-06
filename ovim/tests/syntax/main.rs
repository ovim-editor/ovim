//! Syntax highlighting, Tree-sitter languages, line endings, and expandtab tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;

mod all_languages_test;
mod config_syntax_test;
mod expandtab_test;
mod highlighter_test;
mod java_comment_test;
mod language_detection_test;
mod line_endings_load_save_test;
mod markdown_code_block_test;
mod syntax_multibyte_test;
mod syntax_rehighlight_test;
mod syntax_test;
mod tsx_syntax_test;
