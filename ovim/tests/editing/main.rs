//! Insert/replace/delete/change/paste/indent/surround/register/macro/repeat/undo tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[macro_use]
#[path = "../helpers/editor_test_macro.rs"]
mod editor_test_macro;

mod advanced_editing_test;
mod buffer_version_test;
mod case_change_test;
mod change_operations_test;
mod change_target_test;
mod counted_commands_test;
mod ctrl_commands_test;
mod delete_operations_test;
mod dot_repeat_stale_test;
mod dot_repeat_test;
mod editing_roundtrip_test;
mod grapheme_edit_bughunt_test;
mod indent_operations_test;
mod insert_ctrl_o_eol_test;
mod insert_ctrl_u_test;
mod insert_grapheme_test;
mod insert_normal_history_test;
mod insert_operations_test;
mod insert_special_keys_test;
mod line_operations_test;
mod linewise_register_bughunt_test;
mod macro_register_test;
mod macro_test;
mod number_operations_test;
mod o_command_test;
mod operator_count_test;
mod paste_bug_repro_test;
mod paste_line_endings_test;
mod paste_operations_test;
mod paste_undo_test;
mod pending_register_test;
mod register_append_test;
mod register_operations_test;
mod repeat_action_test;
mod repeat_register_test;
mod replace_command_test;
mod replace_line_break_test;
mod replace_mode_test;
mod surround_test;
mod undo_modified_flag_test;
mod undo_repeat_coverage_test;
mod yank_motion_ranges_test;
