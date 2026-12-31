// The one test program of the crate `worker-api`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod i309_support;

// Test files: one module each.

mod aws_adapters;

mod b854_fence;

mod b857_history;

mod creds;

mod d309qfix_append;

mod d309qfixfix_append;

mod d309qfixfixfix_append;

mod handler;

mod i1262_decision_item;

mod i1339b_report_owed_pass;

mod i1354_check_taken_route;

mod i308_shard_tail;

mod i309_append;

mod lambda_glue;

mod messages;

mod i1335_live_usage;

mod i1465_error_text;

mod i1525_throttled_calls;

mod i1527_report_after;

mod i894_usage_by_model;
