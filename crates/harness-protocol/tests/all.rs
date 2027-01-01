// The one test program of the crate `harness-protocol`. A test keeps its name inside its file's module. The test
// runner starts a process for each test, as before.

// Support modules: what the test files share, declared once.

// Test files: one module each.

mod accounts;

mod api;

mod aws_session_watch;

mod b1034_memory_guard_member;

mod b1037_review_default_text;

mod b1062_wording_1_77_0;

mod b458_repair_prompt;

mod b593_completion_key;

mod b600_service_report;

mod b664_compile_timeout;

mod b668_prompt_help_wire;

mod b696_no_command_sentence;

mod b719_service_step_sentence;

mod b759_output_pins;

mod b776_input_limits;

mod b776_message_limits;

mod b776_report_limits;

mod b776w_follow;

mod b776w_limits;

mod b776w_run_ceiling;

mod b787_engine_wire;

mod b788_engine_labels;

mod b788_label_callers;

mod b790_opencode_keys;

mod b800_opencode_command_limit_key;

mod b803_provider_sharing;

mod b823_b847_joined;

mod b823_look_interval;

mod b831_partial_setup_sentence;

mod b834_as_written_sentence;

mod b841_copy_interval;

mod b842_lost_question;

mod b844_plan_words;

mod b844_report_notes;

mod b847_delivery_word;

mod b850_delivery_note;

mod b853_b854_joined;

mod b854_recovery_wire;

mod b857_message_history;

mod b860_bundle_header;

mod b866_remove_earlier_records_member;

mod b869_continuation_mark;

mod b869_prompt_as_goal_member;

mod b981_summary_engine;

mod catalog;

mod controls;

mod creds_binding;

mod d1293fix_review_goal_line;

mod d1399fix_start_inputs_bound;

mod d1399fixfix_start_inputs_words;

mod d1402fixfixfix_pause_members;

mod d567afix_refused_storage_writes;

mod direct_label_for;

mod engine;

mod engine_config_check;

mod engine_profile;

mod envelope;

mod evidence;

mod fix515_b664_no_test_began;

mod i1065_default_engine_member;

mod i1074_binary_attachments;

mod i1082_read_repos;

mod i1083_message_before_review;

mod i1084_unreadable_detail;

mod i1085_step_line_result;

mod i1091_failed_command_counts;

mod i1094_review_cache_tokens;

mod i1101_recovery_storage;

mod i1102_review_delivered_paths;

mod i1103_partial_counts;

mod i1110_goal_rounds_member;

mod i1111_run_base_member;

mod i1114_base_ref_member;

mod i1128_review_prompt_points;

mod i1130_idle_timeout_retries_member;

mod i1135_backend_version_member;

mod i1142_timed_out_member;

mod i1145_start_when_member;

mod i1146_uploads;

mod i1148_left_out;

mod i1151_content_filter_switch_member;

mod i1157_uploads_member;

mod i1163_stop_message_reason;

mod i1173_wording_1_78_0;

mod i1174_goal_stop_member;

mod i1193_fetch_branches;

mod i1198_effort_switch_member;

mod i1201_check_route;

mod i1212_model_quota_member;

mod i1217_fetch_base;

mod i1233_message_not_delivered;

mod i1235_run_completed_goal_stop;

mod i1250_maxfail_collection;

mod i1262_decisions;

mod i1281_model_choice;

mod i1283_limits_wire;

mod i1291_review_prompt_no_time_box;

mod i1293_review_goal_checks;

mod i1296_stop_words;

mod i1319_workflow_files_member;

mod i1336_base_ref_rule;

mod i1339b_report_session_wire;

mod i1339f_no_result_is_named;

mod i1514_no_failure_is_hidden;

mod d1339rfix_report_session_ok_wire;

mod i1335_live_usage_wire;

mod i1350_progress;

mod i1354_check_result;

mod i1355_run_silence_member;

mod i1365_required_base_member;

mod i1404_codex_model_ids;

mod i1401_unittest_dirs;

mod i1378_message_before_review_doc;

mod i1393_message_fetch_branch;

mod i1393_message_fetch_stage;

mod i1399_start_inputs_member;

mod i1396_acting_principal;

mod i1400_allow_attached_secrets_member;

mod i1413_delivery_problem;

mod i1432_empty_attachments;

mod i1475_bootstrap_line;

mod i1479_fetch_branch_bound;

mod i1489_review_round_sentence;

mod i1346f_full_disk_words;

mod i1500_stop_after_failure;

mod i277v_other_vendor_members;

mod i308_heartbeat_tail;

mod i309_plan_append;

mod i431_manifest_norm_hash;

mod i439_placed_attachments;

mod i514_tool_docs;

mod i514_web_tools_input;

mod i514_web_tools_table;

mod i524g_codex_labels;

mod i54_download_credential_expiry;

mod i567_week_raise;

mod i602_code_search_spellings;

mod i616_command_window_member;

mod i603_harness_tools_key;

mod i683b_guess_minutes;

mod i763_risk_decision;

mod i773_test_account_member;

mod i775_no_stand_in;

mod i888_records_at_start;

mod mcp_template;

mod orchestration;

mod packages_token;

mod profile_bytes;

mod research_copy;

mod research_copy_review;

mod run_aborted;

mod run_kind;

mod runtime;

mod runtime_endpoint;

mod schemas;

mod stage_name_reserved;

mod store;

mod target;

mod test_report;

mod test_report_not_run;

mod tools_input;

mod tools_table;

mod wire_1_24;

mod wire_answered_tokens;

mod wire_cancel_session;

mod wire_direct;

mod wire_direct_attempts;

mod wire_direct_compute;

mod wire_direct_container_signals;

mod wire_direct_failover;

mod wire_direct_identity;

mod wire_direct_input;

mod wire_direct_input_runtime;

mod wire_direct_review;

mod wire_direct_runtime;

mod wire_direct_skills;

mod wire_direct_slices;

mod wire_engine_config;

mod wire_flow_build;

mod wire_goal_brake;

mod wire_messages;

mod wire_reasoning_default;

mod wire_report_card;

mod wire_request_members;

mod wire_research;

mod wire_run_continue_from;

mod wire_transcript;

mod i1490d_default_with_review;

mod i1375_answer_state;
mod i1375_run_ends_word;

mod i1516_every_command_counts;

mod i1527_report_after_wire;

mod i1502_model_region_member;
