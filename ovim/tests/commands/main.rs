//! Ex commands, substitute/global, shell, config, keymaps, Lua, and session tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;

mod command_global_test;
mod command_mode_test;
mod error_handling_test;
mod ex_command_bughunt_test;
mod keymap_support_test;
#[cfg(feature = "lua")]
mod lua_integration_test;
mod path_completion_test;
mod reload_test;
mod session_cleanup_test;
mod shell_commands_test;
mod substitute_command_test;
mod substitute_multiline_test;
mod substitute_parsing_bughunt_test;
