//! Visual charwise, linewise, and blockwise mode tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[macro_use]
#[path = "../helpers/editor_test_macro.rs"]
mod editor_test_macro;

mod find_visual_selection_test;
mod gv_reselect_test;
mod visual_block_bughunt_test;
mod visual_block_insert_newline_test;
mod visual_block_mode_test;
mod visual_ctrl_test;
mod visual_dollar_test;
mod visual_line_commands_test;
mod visual_mode_test;
mod visual_paste_test;
mod visual_selection_render_test;
mod visual_text_objects_test;
