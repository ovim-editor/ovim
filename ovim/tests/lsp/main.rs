//! LSP lifecycle, document sync, completions, diagnostics, hover, references, and breadcrumbs tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[macro_use]
#[path = "../helpers/lsp_test_utils.rs"]
mod lsp_test_utils;

mod breadcrumbs_test;
mod centered_diagnostic_layout_test;
mod completion_menu_render_test;
mod completion_menu_test;
mod completion_undo_corruption_test;
mod diagnostic_echo_test;
mod diagnostic_navigation_test;
mod inlay_hint_wrap_cursor_test;
mod lsp_applied_edits_sync_test;
mod lsp_apply_edit_test;
mod lsp_cancellation_test;
mod lsp_companion_test;
mod lsp_completion_menu_test;
mod lsp_completion_test;
mod lsp_crlf_normalization_test;
mod lsp_diagnostics_initial_load_test;
mod lsp_diagnostics_lifecycle_test;
mod lsp_document_sync_undo_test;
mod lsp_grr_keybinding_test;
mod lsp_hover_test;
mod lsp_idle_sync_cost_test;
#[cfg(unix)]
mod lsp_install_test;
mod lsp_multi_file_test;
mod lsp_multi_root_test;
mod lsp_notification_burst_test;
mod lsp_operations_test;
mod lsp_references_column_test;
mod lsp_slow_server_test;
mod lsp_stale_response_test;
mod lsp_startup_test;
mod lsp_tab_switch_diagnostics_refresh_test;
mod lsp_text_sync_options_test;
mod lsp_watch_roots_test;
mod multiline_diagnostics_test;
#[cfg(unix)]
mod resource_op_undo_errors_test;
mod typescript_lsp_test;
