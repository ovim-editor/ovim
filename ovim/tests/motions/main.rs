//! Motions, text objects, marks, jumps, search, scroll, wrap, and viewport tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[path = "../helpers/viewport_assertions.rs"]
mod viewport_assertions;

mod bracket_motion_test;
mod context_mark_test;
mod ctrl_e_y_scroll_test;
mod cursor_clamping_test;
mod empty_line_text_object_test;
mod find_repeat_test;
mod gg_motion_operators_test;
mod gi_grr_commands_test;
mod go_open_below_wrap_test;
mod goal_column_test;
mod grapheme_column_test;
mod half_page_scroll_test;
mod incremental_search_test;
mod inner_block_lines_test;
mod jump_centering_test;
mod jump_motions_test;
mod jump_navigation_test;
mod keybinding_compat_motions_test;
mod local_marks_test;
mod mark_test;
mod motion_bounds_test;
mod motion_case_number_bughunt_test;
mod motion_edge_cases_test;
mod motion_textobj_bughunt_test;
mod nowrap_cursor_test;
mod operator_edge_motions_test;
mod operator_motion_gaps_test;
mod operator_pending_motions_test;
mod page_scroll_count_test;
mod paragraph_edges_test;
mod paragraph_motion_test;
mod paragraph_object_edge_test;
mod percent_motion_test;
mod scrolloff_test;
mod search_navigation_test;
mod search_positioning_test;
mod search_repeat_test;
mod text_object_braces_test;
mod text_objects_test;
mod unicode_coordinate_test;
mod viewport_commands_test;
mod viewport_idempotence_test;
mod viewport_persistence_test;
mod word_end_next_line_test;
mod word_forward_buffer_end_test;
mod word_motion_perf_test;
mod wrap_click_scroll_test;
mod wrap_eof_scroll_test;
mod wrap_subrow_scroll_test;
mod wrap_viewport_commands_test;
mod zb_edge_cases_test;
