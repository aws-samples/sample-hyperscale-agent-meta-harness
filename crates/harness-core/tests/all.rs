// The one test program of the crate `harness-core`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

// Test files: one module each.

mod b792_engine_pin;

mod bundled_engines;

mod engine_diagnostic;

mod engine_diagnostic_fuzz;

mod engine_diagnostic_plant;

mod engine_profile;

mod i1525_throttle;

mod i524_codex_pin;

mod i524c_codex_profile;

mod i524h_engine_onboarding;

mod profile_mcp;

mod real_profiles;

mod redact;

mod refusal;
