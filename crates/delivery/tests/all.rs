// The one test program of the crate `delivery`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod common;

mod third_party_support;

// Test files: one module each.

mod aws_adapters;

mod b1035_copy_differs;

mod b1035_copy_subjects;

mod b458_flat_export;

mod b458_outgoing_leave_out;

mod b458_outgoing_text;

mod b458_secret_gate;

mod b719_allowlist_remedy;

mod b759_pinned_source;

mod b776w_file_size;

mod b788_engine_evidence;

mod b790_engine_config_files;

mod b821_source_runs;

mod b821_zip_target;

mod b844_evidence_lines;

mod b847_delivery_word;

mod b850_evidence_delivery;

mod b860_thin_source;

mod b866_follow_up_records;

mod checks;

mod credential;

mod d1395bfix_throttle_review;

mod d1395bfix_typed_throttle;

mod d1395bfixfixfix_cov_planning_throttle;

mod d761fix_risk_review;

mod d762fix_risk_model_review;

mod follow_up;

mod gateway;

mod gateway_container_signals;

mod gateway_from_run;

mod gateway_repo_names;

mod git;

mod glob;

mod i1082_gateway_reads;

mod i1086_objective_mark;

mod i1100_objective_whole;

mod i1110_goal_rounds_table;

mod i1111_measured_from;

mod i1112_commit_sentence;

mod i1116_evidence_zip_contents;

mod i1122_read_back_row;

mod i1129_copy_failures;

mod i1193_gateway_fetch_branches;

mod i1196_tries_table;

mod i1217_gateway_fetch_base;

mod i1365_gateway_required_base;

mod i1336_gateway_base_exists;

mod i1393_gateway_message_branch;
mod i1393_gateway_message_stage;
mod i431_manifest_norm_hash;

mod i1223_flat_export;

mod i1226_outgoing_follow_ups;

mod i1233_messages_not_delivered;

mod i1259_end_commit_files;

mod i1296_evidence_stop;

mod i1319_held_back_delivery;

mod i864c3p3_held_back_findings;

mod i1340_gitleaks_value;

mod i1340_kept_history;

mod i1451_keep_attempt;

mod i1479_fetch_stdin;

mod i1479_gateway_fetch_list;

mod i1342_fake_service_text;

mod i1347_flat_follow_up;

mod i1413_throttle;

mod i1344_earlier_messages;

mod i1345_copy_left_out;

mod i1373_evidence_no_report;

mod i301_lockfile_proxy_urls;

mod i1403_one_open_pull_request;

mod i1357_gateway_read_refusals;

mod i1395_codecommit_reads;

mod i1465_error_text;

mod i1395b_planning_throttle;

mod i1395b_throttle_class;

mod i1430_git_tries;

mod i1430_one_bound;

mod i1471_pr_check;

mod i1489_evidence_unfinished_round;

mod i158_manifest_links;

mod i683_build_stop_evidence;

mod i683b_evidence_minutes;

mod i761_labelled_changes;

mod i761_risk_report;

mod i761_risk_zip_guard;

mod i762_risk_model_report;

mod lambda_glue;

mod packager;

mod packager_direct;

mod packager_flow;

mod packager_report;

mod packager_review;

mod repo_names;

mod third_party;

mod third_party_access;

mod third_party_edges;

mod third_party_review;

mod validator;

mod validator_changes;

mod validator_direct;

mod i1527_delivery_seconds;

mod i1527_report_after;
