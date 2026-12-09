//! Renderer, layout, decorations, folds, picker, popups, splits, git/AI/test panels, and headless API tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[path = "../helpers/viewport_assertions.rs"]
mod viewport_assertions;

mod ai_prompt_test;
mod ansi_render_cache_test;
mod breakpoint_follow_test;
mod conceal_mouse_click_test;
mod conceal_wrap_width_test;
mod decoration_drift_test;
mod decoration_projection_test;
mod decoration_snapshot_test;
mod decoration_step_e_test;
mod diff_review_sticky_test;
mod diff_review_test;
mod emoji_tab_rendering_test;
mod file_tree_render_test;
mod fold_test;
mod frame_layout_test;
mod frontend_api;
mod git_tools_test;
mod headless_cli_wrapper_process_test;
mod headless_exec_parity_test;
mod launch_process_cleanup_test;
mod margin_color_centered_test;
mod per_window_wrap_test;
mod picker_mode_test;
mod picker_preview_test;
mod picker_search_test;
mod popup_collision_test;
mod project_nav_test;
mod pseudocode_test;
mod replace_in_files_test;
mod split_line_cache_test;
mod split_longline_live_test;
mod test_panel_test;
mod toast_overlay_test;
mod window_close_test;
mod window_navigation_test;
