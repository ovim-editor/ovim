//! Regression, bug reproduction, input state machine, and Neovim parity tests.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;
#[macro_use]
#[path = "../helpers/key_test_macro.rs"]
mod key_test_macro;

mod bug_reproduction_test;
mod editor_bug_tests;
mod hunt_regressions_test;
mod input_state_machine_test;
mod key_test_macro_regression_test;
mod nvim_parity_test;
