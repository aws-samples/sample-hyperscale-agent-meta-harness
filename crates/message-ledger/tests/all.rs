// The one test program of the crate `message-ledger`. A test keeps its name inside its file's module. The test
// runner starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod support;

// Test files: one module each.

mod admit;

mod b776w_follow;

mod b776w_message_budget;

mod b857_delivered;

mod d1325bfix_not_read;

mod dynamo;

mod edges;

mod i1325_blank_not_read;

mod i1354_check_taken;

mod i1360_sealed_words;

mod i1393_fetch_staged;

mod i1465_table_error_text;

mod lifecycle;

mod model;

mod races;

mod review;

mod review2;

mod table;

mod i1507_next_session;

mod i1510_unreadable_item;

mod i1515_settle_unreadable;

mod i1525_every_state_and_event;
