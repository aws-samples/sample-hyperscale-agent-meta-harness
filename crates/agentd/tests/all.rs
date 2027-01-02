// The one test program of the crate `agentd`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod b790_support;

mod b854_support;

mod b860_support;

mod b860_thin_support;

#[cfg(target_os = "linux")]
mod b979_support;

mod common;

#[cfg(target_os = "linux")]
mod direct_messages_world;

mod direct_support;

mod direct_transcript_support;

mod hook_support;

mod i524_support;

mod research_support;

mod still_there_support;

mod tools_support;

mod web_tools_support;

#[path = "common/tree.rs"]
mod tree;

// Test files: one module each.

mod acp;

mod acp_interrupt;

mod acp_tap;

mod b1013_rig_start_says_which;

mod b1015_cancel_read_line;

mod b1034_memory_guard;

mod b1034_memory_launch;

mod b1034_memory_launch_run;

mod b1034_memory_real;

mod b1034_memory_run;

mod b1034_memory_select;

mod b1034_memory_settings;

mod b1034_memory_words;

mod b1038_commit_messages;

mod b1038_flow_newest_commit;

mod b1050_memory_server;

mod b1050_reap_server;

mod b1051_reap_helper;

mod b1056_goal_follows_messages;

mod b1060_report_git_identity;

mod b1062_report_launch_paths;

mod b592_secret_reach;

mod b592_transcript_secrets;

mod b593_completion_key;

mod b602_brake_files_changed;

mod b633_engine_user;

mod b664_report_build_timeout;

mod b696_test_command_discovery;

mod b759_agentd_pins;

mod b765_report_runtime_log;

mod b765_runtime_pids;

mod b765_runtime_reap;

mod b767_log_rows;

mod b776_digest;

mod b776_events;

mod b776_report_tail;

mod b776_skills_event;

mod b776_summary_fit;

mod b776_turn_summary;

mod b776w_grace;

mod b776w_limits;

mod b776w_messages;

mod b776w_report_budget;

mod b776w_request_caps;

mod b776w_twenty_messages;

mod b788_agentd_labels;

mod b789_layout;

mod b789_model_value;

mod b789_placement;

mod b789_run;

mod b789_tool_tables;

mod b790_engine_settings;

mod b790_hidden_paths;

mod b790_ladder;

mod b790_loopback;

mod b790_opencode_config;

mod b790_permission;

mod b790_prompt_guard;

mod b790_replay;

mod b790_sandbox_config_dir;

mod b790_watchdog;

mod b791_goal_harness;

mod b791_goal_run;

mod b791_goal_wire;

mod b800_command_limit;

mod b800_confirm;

mod b800_shell_limit;

mod b801_review_round_engine;

mod b805_opencode_fable_launch;

mod b823_copies;

mod b823_copies_run;

mod b823_copy_rules;

mod b823_look_cadence;

mod b823_look_run;

mod b823_look_tree;

mod b823_private_repo;

mod b823_spacing;

mod b824_usage;

mod b825_install_step;

mod b831_scoped_installs;

mod b834_logged_prose;

mod b841_copy_cadence;

mod b842_sessions;

mod b842_stop_copy_numbers;

mod b844_focused_rows;

mod b844_stand_in_rules;

mod b847_delivery_word;

mod b850_delivery_note;

mod b851_logged_failing;

mod b854_b857_first_words;

mod b854_ending;

mod b854_marker;

mod b854_recover;

mod b857_earlier_messages;

mod b857_earlier_sessions;

mod b857_engine_working;

mod b857_history_http;

mod b857_now_in_follow_up_rounds;

mod b857_trusted_messages;

mod b857_trusted_sessions;

mod b859_run_env;

mod b859_scratch_git;

mod b860_first_reading;

mod b860_lock_left;

mod b860_no_wait;

mod b860_restore;

mod b860_store_stream;

mod b860_thin_copies;

mod b866_earlier_records;

mod b866_earlier_records_step;

mod b869_goal_from_prompt;

mod b881_cost;

mod b881_private_write;

mod b881_storage_watch;

mod b881_test_switch;

mod b881_tool_result;

mod b881_whole_run;

mod b883_first_process;

mod b884_whole_run;

mod b886_disk_measure;

mod b886_test_write;

mod b890_checked_writes;

mod b890_cost;

mod b890_whole_run;

mod b892_fixture_dates;

mod b892_whole_stop_copy;

mod b904_head_moved;

mod b906_started_from;

mod b906_whole_run;

mod b909_switch_role;

mod b930_end_copy_line;

mod b970_no_delay;

mod b978_base_read;

mod b978_read_retry;

mod b978_start_reads;

mod b979_disk_numbers_kept;

mod b980_stops_beside_the_first_poll;

mod b982_read_back_reads;

mod b988_cancel_before_the_first_ask;

mod b989_earlier_record;

mod b989_earlier_session;

mod b989_end_credentials;

mod b989_refresh_kinds;

mod b993_limit_moment;

mod b995_a_wait_that_is_not_work;

mod b995_cancel_in_the_claim_wait_today;

mod b997_end_of_run_read_lines;

mod b997_own_round_start_line;

mod b997_round_end_line;

mod b997_starts_of_the_process_before;

mod binary;

mod creds;

mod d1325bfix_not_read_at_end;

mod d1325bfix_not_read_wire;

#[cfg(target_os = "linux")]
mod d1354pfix_check_hold;

mod d1354pfix_http_check;

mod d1346fix_disk_line;

mod d1400fix_unread_files;

mod d277rfix_load_fallback;

mod d277rfix_transcript_load_cleared;

mod d308fix_seed_step;

mod d309qfixfix_reminted_answer;

mod d309qfixfixfix_reminted_chain;

mod d524efix_codex_run;

mod direct_activity;

mod direct_attachments;

mod direct_build_switches;

mod direct_cargo;

mod direct_classify;

mod direct_collector;

mod direct_config;

mod direct_containers;

mod direct_context;

mod direct_continue_from;

mod direct_controls;

mod direct_disk;

mod direct_disk_stop;

mod direct_dox_seed;

mod direct_driver;

mod direct_engine_config;

mod direct_engine_config_hook;

mod direct_engine_stop;

mod direct_failover;

mod direct_flow;

mod direct_goal;

mod direct_goal_b728;

mod direct_goal_b777;

mod direct_goal_b777_run;

mod direct_goal_busy;

mod direct_goal_command;

mod direct_goal_command_replay;

mod direct_goal_command_run;

mod direct_goal_command_window;

mod direct_goal_explore;

mod direct_goal_files;

mod direct_goal_hold;

mod direct_goal_machine;

mod direct_goal_off;

mod direct_goal_settings;

mod direct_goal_tree;

mod direct_goal_watch;

mod direct_hold;

mod direct_hooks;

mod direct_hooks_standard;

mod direct_hooks_unit;

mod direct_input;

mod direct_input_auto;

mod direct_input_driver;

mod direct_input_machine;

mod direct_input_triggers;

mod direct_invocation;

mod direct_ladder;

mod direct_launch;

mod direct_local_fault;

mod direct_messages_contract;

mod direct_messages_e2e;

mod direct_messages_fake_engine;

mod direct_messages_hardening;

mod direct_messages_hook;

mod direct_messages_http;

mod direct_messages_reap;

mod direct_messages_unit;

mod direct_messages_wire;

mod direct_observe;

mod direct_observe_run;

mod direct_probe;

mod direct_prune;

mod direct_real_cline;

mod direct_reasoning_default;

mod direct_recorder;

mod direct_records;

mod direct_records_run;

mod direct_report;

mod direct_report_b600;

mod direct_report_budget;

mod direct_report_card;

mod direct_report_command;

mod direct_report_command_parse;

mod direct_report_parse;

mod direct_report_plan;

mod direct_report_run;

mod direct_report_seam;

mod direct_report_session;

mod direct_report_step;

mod direct_request;

mod direct_research_api;

mod direct_research_cli;

mod direct_research_edges;

mod direct_research_extract;

mod direct_research_hook;

mod direct_research_place;

mod direct_research_review;

mod direct_research_route;

mod direct_research_settings;

mod direct_research_sources;

mod direct_retry;

mod direct_review;

mod direct_review_config;

mod direct_review_run;

mod i1489_round_result;

mod i1489_collector_closing;

mod i1489_review_round_closing;

mod i1489_review_round_run;

mod direct_rules;

mod direct_serve_process;

mod direct_skills_place;

mod direct_skills_preflight;

mod direct_skills_run;

mod direct_slices;

mod direct_snapshot;

mod direct_summary;

mod direct_tools_connect;

mod direct_tools_mcp_run;

mod direct_tools_off;

mod direct_tools_register;

mod direct_tools_result;

mod direct_tools_rg;

mod direct_tools_server;

mod direct_tools_settings;

mod direct_tools_summary;

mod direct_transcript;

mod direct_transcript_capability;

mod direct_transcript_chunk;

mod direct_transcript_pipeline;

mod direct_transcript_s3;

mod direct_transcript_settings;

mod direct_transcript_writer;

mod direct_uid_split;

mod emit;

mod engine;

mod engine_exit;

mod engine_neutral;

mod engine_parity;

mod engine_reasoning;

mod engine_user_settings;

mod events;

mod fault_hint;

mod fix515_b696_plain_python;

mod goal_probe_helper;

mod goal_probe_helper_real;

mod health;

mod http;

mod i1025_checked_setup_writes;

mod i1045_look_from_the_place;

mod i1045_open_round_after_a_restart;

mod i1082_read_repos;

mod i1101_recover_storage;

mod i1104_brake_words;

mod i1110_goal_rounds;

mod i1112_engine_git_identity;

mod i1119_by_content_commit;

mod i1129_root_volume;

mod i1132_report_rest_of_time;

mod i1146_uploads;

mod i1148_left_out;

mod i1456_hamignore;

mod i1456fix_review;

mod i1163_goal_message_follow_ups;

mod i1167_encoded_secrets;

mod i1167_redaction_cost;

mod i1174_goal_stop;

mod i1182_tool_call_id_secrets;

mod i1183_split_progress_secrets;

mod i1188_sandbox_launch;

mod i1188_toolchains;

mod i1232_toolchains_review;

mod i1252_toolchain_entry;

mod i1262_decisions_hook;

mod i1295_reachable_ports;

mod i1322_as_process_port;

mod i1322_no_bare_binds;

mod i1342_fake_service_text;

mod i1400_attachment_secrets;

mod i1525_throttled_calls;

mod i601_search_cost;

mod i602_code_search_shapes;

mod i1289_compaction_reader;

mod i1289_compaction_run;

mod i1289_estimate_words;

mod i1294_report_short_tmp;

mod i1296_report_no_shared_budget;

mod i1371_reader;

mod i1371_record_shorthand;

mod i1193_fetch_branches;

mod i1194_large_listings;

mod i1491_preflight_not_started;

mod i1195_model_idle_launch;

mod i1195_model_idle_limit;

mod i1198_effort_step;

mod i1207_read_history;

mod i1208_attachments_steps;

mod i1208_upload_report;

mod i1198_effort_summary;

mod i1214_engine_git_config;

mod i1215_window_share;

mod i1221_window_cutoff;

mod i1249_window_words;

mod i1227_host_plugin_folder;

mod i1228_session_preconditions;

mod i1230_bundle_holds_the_head;

mod i1231_base_rows;

mod i1233_resume_boundary;

mod i1233_seal_names;

#[cfg(target_os = "linux")]
mod i1233_resume_message;

#[cfg(target_os = "linux")]
mod i1233_sealed_message;

#[cfg(target_os = "linux")]
mod i1257_first_prompt_message;

#[cfg(target_os = "linux")]
mod i1493_a_sent_message_is_never_unsent;

#[cfg(target_os = "linux")]
mod i1493_now_before_the_first_prompt;

#[cfg(target_os = "linux")]
mod i1493_now_message_meets_a_provider_failure;

#[cfg(target_os = "linux")]
mod i1493fix_late_hand_out;

#[cfg(target_os = "linux")]
mod i1493last_notice_and_waits;

#[cfg(target_os = "linux")]
mod i1393_message_branch;
mod i1393_message_stage;

#[cfg(target_os = "linux")]
mod i1281_model_switch;

mod i295_spent_route;

#[cfg(target_os = "linux")]
mod i297_fault_rig;

#[cfg(target_os = "linux")]
mod i277_recovery_rows;

mod i277r_session_load;

mod i277r_session_load_config;

mod i277r_session_load_driver;

mod i277r_transcript_load;

mod i277s_silence_restart;

mod i277s_silence_restart_driver;

mod i277v_ladder;

mod i277v_whole_run;

mod i1238_no_command_reason;

mod i1241_list_exit;

mod i1492_list_verdict;

mod i1250_report_test_extras;

#[cfg(target_os = "linux")]
mod i1275_python_test_extra;

mod i1234_grace_clock;

mod i1234_grace_told;

mod i1239_merged_records;

mod i1240_self_check_not_run;

mod i308_seed_from_tail;

mod i309_behind_shard;

mod i461_goal_question;

mod i274_pending_call_runs;

mod i1337_codex_switches;

mod i1356_memory_backed;

mod i1356_memory_left_end;

mod i1356_memory_reads;

mod i514_failure_detail;

mod i514_web_tools;

mod i514_web_tools_layer;

mod i524_codex_config;

mod i524_codex_launch;

mod i524_codex_rows;

mod i524_engine_guard;

mod i524_title_model;

mod i524h_codex_skills_dox;

mod i603_tools_user_off;

mod i579_opencode_starter;

mod i605_conflict_409;

mod i605_conflict_once;

mod i605_upload_time;

mod i683_guess_build;

mod i683s_workspace_guess;

mod i864r6_copy_limits;

mod i759h_adr_closing_lines;

mod i774_restore_safe;

mod i775_compose_no_stand_in;

mod i864_restart_prompt;

mod i879_head_moved_back;

mod i894_usage_by_model;

mod i905_check_rule;

mod i905_cut_write;

mod i905_restore_whole;

mod i917_process_handle;

mod i921_settings_write;

mod i921_whole_run;

mod i925_credential_burst;

mod i933_git_held;

mod i938_disk_stop_word;

mod i939_invoked_twice;

mod i953_cut_look_line;

mod i967_refusal_inside_a_command;

mod i974_git_still_there;

mod nofile;

mod nofile_process;

mod nofile_serve;

mod packages;

mod plain_build_env;

mod restart_prompt_engine;

mod s3;

mod s3_create_only;

mod sandbox_cli;

mod sandbox_creds_socket;

mod sandbox_driver;

mod sandbox_dumpable;

mod sandbox_engine_argv;

mod sandbox_goal_probe;

mod sandbox_launch;

mod sandbox_mode;

mod sandbox_nobody;

mod sandbox_nobody_driver;

mod sandbox_policy;

mod sandbox_probe;

mod sandbox_seam;

mod sandbox_shared_tmp;

mod sandbox_tool_env;

mod stall;

mod time_ulid;

mod turn_commit_identity;

mod turn_commit_modes;

mod turn_commit_owner;

mod workspace;

mod workspace_redirect;

mod i135_region_bound;

#[cfg(target_os = "linux")]
mod i1301_kept_request;

#[cfg(target_os = "linux")]
mod i1441_test_command_file;

mod i1323_loopback_bind;

mod i1323_sandbox_closed_ports;

mod i1324_unfinished_round_error;

mod i1319_held_back_words;

#[cfg(target_os = "linux")]
mod i1325_next_messages_in_rounds;

mod i1325b_unread_at_end;

mod i1325_not_read_after_the_ack;

mod i1345_install_output;

mod i1346_report_disk_room;

mod i1346d_report_full_disk;

mod i1346e_disk_and_sessions;

mod i1346f_full_disk_hides_no_failed_test;

mod i1346g_report_leftovers;

mod i1346h_report_hides_then_cuts;

mod i1346q_question_folders;

mod i1346r_report_frees_the_session;

mod i1355_run_silence_launch;
mod i431_manifest_norm_hash;
mod i616_command_window_request;
mod i616_command_window_run;

#[cfg(target_os = "linux")]
mod i1354_check_hold;

mod i1360_review_round_messages;

mod i1360_seal_before_round_hook;

mod i1338_goal_decision;

mod i1338_options_rule;

mod i1388_creds_accept;

mod i1406_end_record_on_full_root;

mod i1428_copies_off_root;

mod i1387_accept_retry;

mod i1384_loaded_route_switch;

mod i1390_now_round;

mod i1412_reap_counts_once;

mod i1410_message_read_by_ended_round;

#[cfg(target_os = "linux")]
mod i1410_messages_answered;

mod i1423_next_step;

mod i20_window_class;

mod i1397_continue_hint;

mod i1339b_report_owed;

mod i1339c_report_goes_on;

mod i1339d_report_new_checkout;

mod i1339e_output_edge;

mod i1339f_setup_used_the_session;

mod d1339rfix_repair_report_owed;

mod i1335_live_usage;

mod i1335p_cline_frames;

mod i1290_subagent_usage;

mod i1437_review_seed;

mod i295_outage_run;

mod i295_equal_jitter;

mod i295fix_spent_jitter;

mod i1439_circles_end;
mod i1439_d1439fix_review;
mod i1439_dead_loop_open_goal;
mod i1439_memory_and_tree;
mod i1439_rounds_that_read;

#[cfg(target_os = "linux")]
mod i590_base_tests;

#[cfg(target_os = "linux")]
mod i590_base_tests_parts;

#[cfg(target_os = "linux")]
mod d590qfix_support;

#[cfg(target_os = "linux")]
mod d590qfix_base_memory;

#[cfg(target_os = "linux")]
mod d590qfix_base_leg;

#[cfg(target_os = "linux")]
mod d590qfix_base_state;

#[cfg(target_os = "linux")]
mod d590qfix_base_paths;

#[cfg(target_os = "linux")]
mod d590qfix_review;

#[cfg(target_os = "linux")]
mod d590qfixfix_base;

#[cfg(target_os = "linux")]
mod d590qfixfixfix_base;

#[cfg(target_os = "linux")]
mod d590fix4_base;

mod i1432_empty_attachment_placed;

mod i1475_bootstrap_install;

mod i686_brake_words;

mod i1488_report_saved;

mod i1488_report_from_memory;

mod i1488_store_parts;

mod i1494_cancel_report;

mod i1494fix_cancel_words;

mod i1375_answer_taken;

mod i1500_report_stop_words;
mod i1519_answer_of_another_session;

mod i1514_upload_words_hide_then_cut;

mod i1503_review_head;

mod i1507_session_hand_over;

mod i1508_waiting_rounds;

mod i1510_slow_branch;

mod i1512_cancel_before_the_error;
mod i1515_late_branch;

#[cfg(target_os = "linux")]
mod i1512_cancel_beside_a_message;

#[cfg(target_os = "linux")]
mod i1512_chain_to_the_next_session;

mod i1512_work_gives_the_retries_back;

mod i1518_base_of_later_sessions;

#[cfg(target_os = "linux")]
mod i1517_a_failing_route_is_left;

mod i1524_hold_end;

mod i1525_a_vote_that_was_not_sent;

mod i1527_report_after;

mod i1525_nested_runs;

mod i1543_result_files;

mod i1531_codex_system_error;

mod i1549_ignored_submodule;
