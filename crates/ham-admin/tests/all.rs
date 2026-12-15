// The one test program of the crate `ham-admin`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

#[path = "../../ham/tests/support/mod.rs"]
mod support;

// Test files: one module each.

mod cli;

mod i1361_runs;
