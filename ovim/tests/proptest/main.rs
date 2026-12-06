//! Property-based tests for buffer, cursor, motions, operators, and LSP.

#[macro_use]
#[path = "../helpers/mod.rs"]
mod helpers;

mod proptest_buffer;
mod proptest_cursor;
mod proptest_lsp;
mod proptest_motions;
mod proptest_operators;
