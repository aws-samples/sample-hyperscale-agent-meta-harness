// The one test program of the crate `control-api`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod chat_support;

#[path = "../../worker-api/tests/i309_support/mod.rs"]
mod i309_support;

mod support;

// Test files: one module each.

mod aws_adapters;

mod aws_chat_routes;

mod aws_controls;

mod aws_session_watch;

mod b1034_memory_guard;

mod b1034_memory_guard_kept;

mod b1034_memory_guard_stored;

mod b1053_update_queue;

mod b1062_opencode_stage_model;

mod b458_secret_repair_switch;

mod b668_helper_one_attempt;

mod b668_prompt_help_route;

mod b776w_limits;

mod b787_engine_start;

mod b788_control_words;

mod b800_opencode_engine_config;

mod b804_admit;

mod b805_opencode_sharing_start;

mod b821_follow_up_routes;

mod b823_inventory;

mod b839_release_label;

mod b841_copy_interval;

mod b841_starts;

mod b850_delivery_note;

mod b853_cancel_recorded;

mod b854_recovered_copy;

mod b855_last_session;

mod b860_copy_parts;

mod b869_continuation_mark;

mod b881_before_refusal;

mod b906_before_refusal;

mod b981_summary_engine;

mod bad_body;

mod cost;

mod cursor;

mod d757fix_follow_up_ticket;

mod d21fix_costs_range;

mod d1325bfix_run_list_messages;

mod d1329c_stage_values;

mod d1329cfix_stage_start;

mod d309qfix_reader;

mod d309qfixfix_reader;

mod d1402fixfixfix_cancel_pause;

mod d569qfix_event_timeout;

mod d569qfix_synonyms_coverage;

mod direct;

mod direct_compute;

mod direct_compute_ssm;

mod direct_container_signals;

mod direct_engine_config;

mod direct_goal_limits;

mod direct_members;

mod direct_models;

mod direct_pack;

mod direct_reasoning;

mod direct_resume;

mod direct_retry;

mod direct_review;

mod direct_stage;

mod events_tail;

mod handler;

mod head_route;

mod i1065_stage_default_engine;

mod i1065_stage_default_model;

mod i1069_test_command;

mod i1082_read_repos;

mod i1135_backend_version;

mod i1146_uploads;

mod i1151_content_filter_switch;

mod i1164_repo_allowlist_start;

mod i1176_waiting_uploads;

mod i1184_new_repo_allow;

mod i1193_fetch_branches;

mod i1198_lower_effort_switch;

mod i1525_throttled_calls;

mod i277v_other_vendor_switch;

mod i1201_start_check;

mod i1212_model_quota;

mod i1217_fetch_base;

mod i1257_held_run_message;

mod i1262_decisions_route;

mod i1283_aws_limits;

mod i1283_limits_route;

mod i1290_gpt62_tiers;

mod i1329_stage_reads;

mod i1332_codex_prices;

mod i1350_progress;

mod i1361_admin_runs;

mod i1281_model_choice;

mod i1319_workflow_files_setting;

mod i1355_run_silence;

mod i1336_check_base_ref;

mod i1354_check_messages;
mod i1357_read_allowlist_start;

mod i1365_required_base;
mod i1391_pinned_protocol;
mod i1393_gateway_adapter;
mod i1396_controllers;
mod i1399_start_inputs;
mod i54_download_signer;
mod i54_signer_failure_line;
mod i54_signer_fallback;
mod i616_command_window;

mod i1413_summary;

mod i1422_check_compute;

mod i1432_empty_attachments;

mod i1465_error_text;

mod i1477_list_question;

mod i1479_fetch_branches;

mod i21_costs_route;

mod i21_tiers;

mod i309_append_and_read;

mod i567_not_served;

mod i567b_tag_at_start;

mod i646_owner_stores;

mod i603_harness_tools_start;

mod i763_risk_decision;

mod i763_risk_decision_aws;

mod i569_tag_synonyms_aws;

mod i569_tag_synonyms_routes;

mod i859_label_guard;

mod i859_label_read;

mod i864r1_snapshot_written_over;

mod i864u_test_report_route;

mod i894_per_call_cost;

mod i894_price_rows;

mod i894_updating;

mod i757_ticket_index;

mod i773_test_account;

mod i524g_codex_catalog;

mod input;

mod input_aws;

mod lambda_glue;

mod messages;

mod r43_schedule_start;

mod r43fix_schedule_uploads;

mod repo_names;

mod run_continue_from;

mod run_index;

mod search_route;

mod snapshot;

mod tags_route;

mod transcript_aws;

mod transcript_route;

mod version;

mod i1335_live_usage;

mod i1490_opus_5_6;

mod i1490d_served_list;

mod i1490d_stored_model;

mod i1375_answer_taker;
mod i1503_review_head;

mod i1527_report_after;

mod i637_check_machine;

mod i1502_model_region;

mod i1548_list_reads;
