// The one test program of the crate `run-session`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

#[path = "../../worker-api/tests/i309_support/mod.rs"]
mod i309_support;

#[path = "../../delivery/tests/common/mod.rs"]
mod delivery_common;

mod support;

// Test files: one module each.

mod aws_adapters;

mod aws_compute;

mod aws_research_policy;

mod aws_run_index;

mod aws_run_name;

mod aws_run_tags;

mod b1035_copy_notice;

mod b1053_update_hold;

mod b458_repair_review;

mod b458_secret_repair;

mod b668_help_prompt;

mod b759_pinned_delivery;

mod b776_pr_comments;

mod b776_state_message;

mod b776w_answers_paging;

mod b776w_provider_silence;

mod b776w_run_limits;

mod b787_engine_session;

mod b788_engine_words;

mod b803_failover_sharing;

mod b805_opencode_session;

mod b815_capacity_reason;

mod b821_zip_delivery;

mod b823_blocked_copy;

mod b823_pair;

mod b841_copy_interval;

mod b842_lost_event;

mod b847_delivery_word;

mod b853_b854_cancel_read_back;

mod b853_cancel_sticks;

mod b854_recovery;

mod b854_use_rule;

mod b862_catalog_launch;

mod b862_policy;

mod b875_detail_sentences;

mod bedrock_converse_wire;

mod chat_index;

mod chat_index_aws;

mod compute_choice;

mod container_choice;

mod d309qfix_append;

mod d1395bfix_history_budget;

mod d1395bfix_planning_wait;

mod d1395bfixfix_planning_wait;

mod d1395bfixfixfix_planning_wait;

mod d1395bfixfixfix_wait_reason_drop;

mod d762fix_risk_model;

mod d1402fix_failed_starts;

mod d1402fixfix_pause_check;

mod d1402fixfixfix_pause_callback;

mod d1402fixfixfixfix_review;

mod d1402fixfixfixfix_run_labels;

mod d1402fix5_review;

mod deliver;

mod deliver_flow;

mod deliver_follow_up;

mod deliver_starter;

mod deliver_third_party;

mod end_of_run;

mod engine_config_request;

mod event_order;

mod failover_routes;

mod finalize_compute;

mod finalize_slots;

mod i1082_prepare_read_repos;

mod i1086_objective_chars;

mod i1100_objective_record;

mod i1101_full_storage;

mod i1105_title_ban;

mod i1107_blocked_reason;

mod i1111_records_commit;

mod i1114_destination_branch;

mod i1114_started_from;

mod i1122_read_back_words;

mod i1145_hold;

mod i1148_left_out;

mod i1456_hamignore_sentence;

mod i1151_provider_stop;

mod i1157_remove_uploads;

mod i1161_start_commit;

mod i1174_goal_stop_stalled;

mod i1191_task_title;

mod i1193_prepare_fetch_branches;

mod i1479_prepare_fetch_list;

mod i1196_switch_comment;

mod i1205_wake;

mod i1205_wake_aws;

mod i1206_refused_start;

mod i1213_after_done;

mod i1223_merge_words;

mod i1223_repair_time;

mod i1226_repair_claims;

mod i1233_message_not_delivered;

mod i1235_outcome_code;

mod i1240_self_check_not_run;

mod i1247_older_worker;

mod i1286_no_end_record;

mod i1319_workflow_files_plan;

mod i1525_throttled_calls;

mod i864c3p3_held_back_card;

mod i1324_unfinished_claim_reason;

mod i1339_repair_time;

mod i1339b_report_session;

mod i1339c_report_chain;

mod i1339d_report_causes;

mod i1339e_report_end;

mod i1339f_no_result_after_the_sessions;

mod d1339rfix_repair_report_session;

mod d1339rfix_report_session_reason;

mod i1350_artifact_ready;

mod i1354_check_wait_copy;

mod i1340_rewritten_notice;

mod i1355_run_silence;

mod i1359_whole_wall_time;

mod i1344_earlier_messages;

mod i1373_no_report_words;

mod i1368_session_ended;

mod i1362_ended_on_index;

mod i1384_loaded_route_delivery;

mod i1395b_planning_wait;

mod i1395b_wait_reason_write;

mod i1365_required_base;

mod i1383_older_definition;

mod i1404_invocation_refusal;

mod i1404_refusal_rule;

mod i1402_lost_sessions;

mod i1432_older_worker_empty;

mod i277v_chain;

mod i309_harness_append;

mod i524g_codex_words;

mod i569_aws_tag_synonyms;

mod i569_tag_synonyms;

mod i577_tag_retry;

mod i683b_pr_minutes;

mod i762_risk_model;

mod i864r1_read_back_version;

mod i906_detail_words;

mod input_wait;

mod lambda_glue;

mod machine;

mod name_run;

mod prepare_container_signals;

mod prepare_from_run;

mod prepare_start;

mod r43_series_hold;

mod r43fix_series_records;

mod reaper_machine;

mod reasoning_default;

mod research_policy;

mod research_policy_auto;

mod run_index_touch;

mod session_lost;

mod slice_loop;

mod slice_rules;

mod start_retry;

mod start_session_compute;

mod start_session_container;

mod start_session_discard;

mod summary_new_kinds;

mod summary_research;

mod tag_run;

mod test_report;

mod words;

mod i1390_goal_open_stalled;

mod i1413_delivery_problem;

mod i1428_disk_refused_label;

mod i1429_stage_reads;

mod i1436_stage_values;

mod i1463_blocked_reason_text;

mod i1465_error_text;

mod i1471_prcheck_machine;

mod i1488_copy_size;

mod i1489_unfinished_review_round;

mod i864n5_unseen_last_session;

mod i616_command_window_waits;

mod i1490d_series_model;

mod i1503_review_head;

mod i1507_messages_across_sessions;

mod i1375_refused_next_session;
mod i1510_unreadable_message;

mod i1515_end_writes;

mod i1512_cancelled_run_says_so;
mod i1515_one_last_event;
mod i1516_plan_size;

mod i1536_decision_item_stores;

mod i1525_every_end_is_told;
mod i1527_report_after;

mod i1504_not_started;

mod i637_rust_machine;

mod i1502_model_region;
