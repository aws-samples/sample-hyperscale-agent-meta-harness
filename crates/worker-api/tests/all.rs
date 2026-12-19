// The one test program of the crate `worker-api`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

// Test files: one module each.

mod aws_adapters;

mod b854_fence;

mod b857_history;

mod creds;

mod handler;

mod i1262_decision_item;

mod i1339b_report_owed_pass;

mod i1354_check_taken_route;

mod i308_shard_tail;

mod lambda_glue;

mod messages;

mod i1335_live_usage;
