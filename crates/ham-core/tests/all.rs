// The one test program of the crate `ham-core`. A test keeps its name inside its file's module. The test runner
// starts a process for each test, as before.

// Support modules: what the test files share, declared once.

mod runname_common;

#[path = "../../ham/tests/thread_clock/mod.rs"]
mod thread_clock;

// Test files: one module each.

mod agents;

mod alert;

mod attachments_read;

mod aws_session_watch;

mod b1034_memory_guard_help;

mod b1034_memory_guard_keys;

mod b1037_user_review_file;

mod b1041_review_history;

mod b1041_review_refresh;

mod b1053_wait_for_stage_update_key;

mod b1062_opencode_stage_model;

mod b458_secret_repair_key;

mod b458_secret_repair_notice;

mod b513_needs_update;

mod b513_update_notice;

mod b513_update_notice_key;

mod b513_update_texts;

mod b584_backend_flags;

mod b584_backends_config;

mod b584_backends_core;

mod b584_idempotency;

mod b584_review_core;

mod b602_goal_card_no_delivery;

mod b668_prompt_help_key;

mod b668_prompthelp;

mod b688_max_run_key;

mod b688_session_card;

mod b730_phase_listed;

mod b776_client_limits;

mod b776_input_limits;

mod b776w_client_limits;

mod b776w_follow;

mod b776w_limits_keys;

mod b787_catalog;

mod b787_engine_key;

mod b787_engines_table;

mod b787_opencode_rows;

mod b787_run_texts;

mod b789_default_rules_root;

mod b800_limit_notice;

mod b800_opencode_limit_texts;

mod b801_help_names_no_engine;

mod b803_catalog_sharing;

mod b803_provider_sharing_key;

mod b804_update_core;

mod b805_opencode_catalog_row;

mod b805_opencode_sharing;

mod b814_sharing_switch;

mod b817_skills_notice_engine;

mod b821_default_rules;

mod b823_copy_seconds_key;

mod b823_saved_copy;

mod b826_wait_stop_notice;

mod b841_copy_interval_key;

mod b842_copy_notices;

mod b842_lost_session;

mod b843_core;

mod b846_client_notices;

mod b847_default_rules;

mod b850_delivery_note_key;

mod b853_b854_copy_words;

mod b853_cancel_note;

mod b853_silent_after_cancel;

mod b854_lost_words;

mod b854_pull_read_back;

mod b854_recover_after_stop_key;

mod b854_silence_words;

mod b855_stored_end;

mod b862_failover;

mod b862_names;

mod b862_rows;

mod b864_window;

mod b866_earlier_records_key;

mod b869_prompt_as_goal_key;

mod b881_notice;

mod b881_pull_before_refusal;

mod b891_disk_notices;

mod b904_copy_words;

mod b906_notice;

mod b981_engine_names;

mod build_settings;

mod chat;

mod command;

mod command_clone;

mod command_config_verbs;

mod command_continue_target;

mod command_direct;

mod command_emptied;

mod command_engine;

mod command_input;

mod command_members;

mod command_model;

mod command_pack;

mod command_push;

mod command_snapshot;

mod command_typo;

mod compute_setting;

mod config;

mod config_bounded;

mod config_dir;

mod config_edit;

mod config_edit_prop;

mod config_edit_spans;

mod config_hostile;

mod config_input;

mod config_keys;

mod config_model;

mod config_mouse;

mod config_read;

mod config_report;

mod config_write;

mod container_signals;

mod container_signals_setting;

mod convergence;

mod d1247cfix_older_worker_notice;

mod d1286fix_cargo_notice_words;

mod d1293fix_review_history;

mod d1302fix_review_core;

mod d1302fix_review_pure;

mod d1304fix_review;

mod d1331fix_lone_dash_prompt;

mod d1350pfix_watch_setting;

mod d135fix_region_notice;

mod d1390fix_exit_stalled_help;

mod d1399fix_continue_carry;

mod d1399fixfix_unknown_words;

mod d1402fix_end_words;

mod d1402fixfix_pause_words;

mod d1402fixfixfix_paused_gap;

mod d21fix_costs_render;

mod d569qfix_synonym_spec_coverage;

mod d762fix_risk_score_record;

mod deprecation_notices_key;

mod direct_outcome;

mod download;

mod dynamo_rules;

mod editor;

mod engine_config_card;

mod engine_file;

mod engine_hostile;

mod engine_names;

mod engine_texts;

mod engines;

mod envnames;

mod events_view;

mod exit;

mod failover_card;

mod fix515_sharing_rules;

mod fix515_update_rules;

mod flow_card;

mod followup;

mod goal_card;

mod goal_limits_keys;

mod goal_loop_notices;

mod gzip;

mod gzip_blocks;

mod gzip_corpus;

mod harness_prompts;

mod head;

mod help;

mod history;

mod i1065_stage_engine_layer;

mod i1065_stage_model_layer;

mod i1066_not_commands;

mod i1068_watch_options;

mod i1070_rules_show_skills;

mod i1082_read_option;

mod i1101_storage_full_words;

mod i1109_resume_compute;

mod i1114_pr_into_base_key;

mod i1123_say_now;

mod i1130_idle_timeout_retries_key;

mod i1145_start_options;

mod i1146_attach_uploads;

mod i1148_left_out_warns;

mod i1151_content_filter_switch_key;

mod i1151_provider_stop_state;

mod i1157_fit_request;

mod i1157_keep_uploads;

mod i1161_start_commit_row;

mod i1165_container_signals_flag;

mod i1176_keep_uploads_key;

mod i1191_own_task;

mod i1193_fetch_branch_option;

mod i1197_instances_sandbox;

mod i1198_content_filter_lower_effort_key;

mod i1201_check_option;

mod i1212_quota_codes;

mod i1217_fetch_base_option;

mod i1219_run_id_after_word;

mod i1226_records_key_like;

mod i1233_retry_words;

mod i1233_say_status_parse;

mod i1234_grace_flag;

mod i1236_signed_links_key;

mod i1237_resume_uploads_texts;

mod i1255_commit_identity;

mod i1257_held_run_words;

mod i1262_decisions_parse;

mod i1263_runway;

mod i1264_runway_ask;

mod i1269_placement;

mod i1271_watch_lines;

mod i1272_profile_banner;

mod i1273_resume_lines;

mod i1277_stamps_and_markers;

mod i1281_model_choice_client;

mod i1283_limit_words;

mod i1283_throttle_rule;

mod i1286_no_end_record_words;

mod i1289_compaction_notice;

mod i1293_review_history;

mod i1299_runs_q;

mod i1301_continue_default;

mod i1302_one_stage;

mod i1304_watch_notices;

mod i1304_watch_session_setting;

mod i1315_tag_parse;

mod i1319_delivery_workflow_files_key;

mod i1324_unfinished_claim_card;

mod i1331_prompt_reader;

mod i1331_prompt_source_box_help;

mod i1331_prompt_source_conflicts;

mod i1331_prompt_source_parse;

mod i1332_codex_rows;

mod i1332_unavailable_engine_rows;

mod i1335_costs_active;

mod i1339b_report_session_end;

mod i1340_repair_words;

mod i1349_review_group;

mod i1350_watch_until;

mod i1354_check_lines;

mod i1355_silence_key;

mod i1357_read_refusal_bound;

mod i135_route_list;

mod i1360_sealed_words;

mod i1362_ended_on_row;

mod i1364_watch_events;

mod i1365_base_pin_option;

mod i1368_session_list;

mod i1369_memory_notices;

mod i1370_nonce_help;

mod i1384_session_loaded_switch_notice;

mod i1393_message_branch_words;

mod i1396_acting_line;

mod i1399_continue_carry;

mod i1400_allow_attached_secrets_option;

mod i1402_lost_sessions;

mod i1410_answer_notes;

mod i1413_delivery_line;

mod i1423_goal_card_resume;

mod i1432_empty_attach_read;

mod i1437_review_start;

mod i1439_circle_card;

mod i1459_lookup_wait_key;

mod i1466_held_view;

mod i1470_wording;

mod i1472_aws_env_credentials_key;

mod i1475_failed_output_key;

mod i1479_fetch_branch_option;

mod i1490_opus_5_6;

mod i1490d_default_model;

mod i1494fix_cancel_card;

mod i1495_aws_review;

mod i1503_review_head_option;

mod i1504_not_started;

mod i1507_interrupts_per_session;

mod i1510_closed_words;

mod i1527_report_after_key;

mod i16c_context_option;

mod i21_costs_render;

mod i277r_session_loaded_notice;

mod i277v_chain;

mod i277v_content_filter_other_vendor_key;

mod i454_keyboard_enhancement_key;

mod i518_latest;

mod i524g_codex_catalog;

mod i524g_codex_choice;

mod i524h_engine_preview;

mod i540_story;

mod i567b_tag_option;

mod i568_tag_query;

mod i569_purpose_word;

mod i569_synonym_judge;

mod i569_synonym_matching;

mod i569_synonym_store;

mod i577_retry_request;

mod i578_dox_setting;

mod i590_report_tests_row;

mod i600_code_search_rule;

mod i603_harness_tools_texts;

mod i616_command_window_key;

mod i637_rust_setting;

mod i637_rust_words;

mod i686_card_files;

mod i757_ticket_core;

mod i762_risk_score_record;

mod i763_risk_command;

mod i773_test_account_key;

mod i864_copy_late;

mod i864_list_gap;

mod i864n3_stop_saved;

mod i883_cancel_words;

mod i883_saved_row_read_back;

mod i892_engine_rows;

mod i897_gpt_windows;

mod i938_disk_stop_notice;

mod i967_no_space_named;

mod input_fold;

mod label_missing;

mod lifecycle_flow;

mod link_line;

mod mascot_key;

mod mascot_motion_key;

mod messages;

mod meters;

mod model_reasoning;

mod model_routes;

mod models;

mod notices;

mod number_text;

mod pack;

mod pack_history;

mod paste;

mod poll;

mod poll_open_run;

mod poll_sweep;

mod r43_every_options;

mod r43fix_every_uploads;

mod r4b_capacity_rule;

mod redact_display;

mod registry;

mod registry_settings;

mod render;

mod render_input;

mod report_card;

mod request;

mod request_default_bytes;

mod request_engine;

mod request_input;

mod research_notices;

mod result_observations;

mod resume;

mod retry;

mod review_research_run;

mod review_round;

mod router;

mod router_earlier_word;

mod router_now;

mod rules;

mod rules_history;

mod run_continue_from;

mod run_index;

mod run_settings;

mod runfilter;

mod runfilter_key_label;

mod runname_judge;

mod runname_plan;

mod runname_seed;

mod runsearch;

mod runtag_edit;

mod runtag_effective;

mod runtag_grammar;

mod runtag_guard;

mod runtag_judge;

mod runtag_key;

mod runtag_plan;

mod runtag_vocab;

mod runtag_wire;

mod sanitize;

mod sanitize_display;

mod sanitize_stream;

mod search;

mod session_limits_rules;

mod settings_docs;

mod settings_registry;

mod skills_card;

mod skills_namespace;

mod skills_read;

mod snapshot;

mod stall_new_calls_key;

mod state;

mod stored;

mod tables;

mod tagexplore;

mod testfirst_order;

mod tool_rows;

mod transcript;

mod utility;

mod utility_builtin;

mod utility_purposes;

mod utility_seams;

mod i1544_pr_close_parse;

mod i1502_model_region;
