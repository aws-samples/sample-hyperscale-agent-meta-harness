// The one test program of the crate `ham`. A test keeps its name inside its file's module. The test runner starts a
// process for each test, as before.

// Support modules: what the test files share, declared once.

mod chat_support;

mod chatfx;

mod clonefix;

mod formfx;

mod home;

mod packagerfx;

mod stages;

mod support;

mod tagsfx;

mod thread_clock;

// Test files: one module each.

mod alias_notice;

mod api;

mod attach_call_sites;

mod aws_cli_profiles;

mod aws_cli_runner;

mod aws_profile_kinds;

mod aws_session_watch;

mod b1034_both_members;

mod b1034_memory_guard_start;

mod b1034_memory_watch;

mod b1039_burst_first_key;

mod b1039_prompt_help_panel_keys;

mod b1041_review_default_refresh;

mod b1042_small_points;

mod b1053_update_queue_start;

mod b1062_opencode_stage_model;

mod b1062_stage_engine_texts;

mod b513_mouse;

mod b513_row0;

mod b513_tui;

mod b513_update_texts;

mod b584_aim;

mod b584_backends;

mod b584_cli_backends;

mod b584_review_backends;

mod b584_review_doctor;

mod b584_review_tui;

mod b584_tui_backends;

mod b668_command_line_never_asks;

mod b668_prompt_help_calm;

mod b668_prompt_help_form;

mod b668_prompt_help_minors;

mod b668_prompt_help_one_attempt;

mod b668_prompt_help_panel;

mod b668_prompt_help_wiring;

mod b689_resume_key;

mod b730_runs_list;

mod b776_request_guard;

mod b776w_copy_limit;

mod b776w_follow_send;

mod b787_engine_choice;

mod b787_engine_cmd;

mod b787_engine_start;

mod b800_engine_opencode_limit;

mod b803_doctor_sharing;

mod b803_tui_sharing;

mod b804_update;

mod b814_sharing_switch;

mod b823_texts;

mod b823_tui;

mod b832_notice_widths;

mod b836_agent_rows;

mod b836_card_blocks;

mod b841_copy_interval_start;

mod b842_snapshot_names;

mod b842_tui;

mod b843_client;

mod b846_ended_run_screens;

mod b846_guide;

mod b846_notices;

mod b846_pr_words;

mod b846_watch_json;

mod b850_delivery_note_start;

mod b852_second_hotkey;

mod b853_cancel_cli;

mod b853_runs_note;

mod b854_recover_after_stop_start;

mod b860_pull_parts;

mod b862_model_window;

mod b862_older_backend;

mod b862_server_names;

mod b866_earlier_records_start;

mod b869_prompt_as_goal_start;

mod b881_pull_before_refusal;

mod b881_watch_lines;

mod b884_watch_json;

mod b891_watch_json_ended;

mod b891_watch_lines;

mod b906_watch;

mod b961_runs_first_row_loop;

mod b961_runs_newest_read;

mod b961_runs_newest_tui;

mod b962_watch_update_reads;

mod b974_older_reason_tui;

mod b981_engine_names;

mod b981_rules_texts;

mod bridge_profile;

mod card_usage;

mod chat_routes;

mod cli;

mod cli_runs_names;

mod cli_runs_tags;

mod cli_stage_unresolved;

mod clone;

mod clone_cli;

mod clone_packager;

mod commands;

mod config_migrate;

mod config_old_folder;

mod config_verbs;

mod config_writer;

mod d1301fix_continue_refresh;

mod d1302fix_review;

mod d1315hfix_run_on_no_backend;

mod d569qfix_synonyms_backends;

mod d1315hfix_tag_unknown_run;

mod d1325bfix_not_read_record;

mod d1331fix_composer_prompt_sources;

mod d1350pfix_box_threshold;

mod d1350pfix_watch_cov;

mod d1355fix_composer_silence;

mod d1367fix_json_review;

mod d1367fixfix_error_arms;

mod d1367fixfix_shell_arms;

mod d1399fix_tui_follow_up_carry;

mod d1402fixfixfix_paused_rows;

mod d21fix_costs_cli;

mod d21fixfix_cost_json;

mod d520bfix_prompt_view_keys;

mod d520bfix_support_crates;

mod i524_settings_engine;

mod d578fix_dox_install;

mod d757fix_ticket_review;

mod direct;

mod direct_card;

mod direct_review;

mod dnew_r45b_say_model;

mod doctor_catalog;

mod doctor_catalog_wiring;

mod doctor_versions;

mod engine_cmd;

mod escape;

mod events_late_completion;

mod events_late_id;

mod fix515_sharing_backend;

mod flow_card_screens;

mod followup_engine;

mod followup_head;

mod followup_head_standin;

mod followup_repo;

mod followup_start;

mod help_cli;

mod history_routes;

mod i1065_tui_stage_engine;

mod i1065_tui_stage_model;

mod i1068_cli_options;

mod i1069_test_command_start;

mod i1070_rules_show_skills;

mod i1074_binary_attach_start;

mod i1079_watch_once;

mod i1082_read_start;

mod i1107_blocked_reason_rows;

mod i1108_pr_earlier_run;

mod i1114_pr_into_base_start;

mod i1123_say_message;

mod i1130_idle_retries_start;

mod i1145_held_start;

mod i1146_upload_start;

mod i1151_content_filter_switch_start;

mod i1151_provider_stop_rows;

mod i1151_provider_stop_watch;

mod i1164_composer_words;

mod i1164_refused_start;

mod i1174_goal_stop_views;

mod i1193_fetch_branch_start;

mod i1197_instances_notice;

mod i1198_lower_effort_start;

mod i1201_check_start;

mod i1212_quota_views;

mod i1213_after_reason;

mod i1220_held_phase;

mod i1233_retry_words;

mod i1233_sealed_message_client;

mod i1235_goal_stop_list;

mod i1236_signed_links;

mod i1257_held_run_say;

mod i1262_decisions_cli;

mod i1263_runs_runway;

mod i1263b_backends_fanout;

mod i1264_runs_ask;

mod i1268_held_backends;

mod i1268fix_aim_order;

mod i1269_repo_backends;

mod i1270_check_older_stage;

mod i1270_update_backends;

mod i1270_update_notice;

mod i1271_doctor_allowlists;

mod i1271_tui_form_models;

mod i1271_tui_runs_filter;

mod i1271_tui_search;

mod i1271_watch_backends;

mod i1272_doctor_causes;

mod i1272_doctor_not_reached;

mod i1273_config_backends;

mod i1273_not_found;

mod i1273_resume_backends;

mod i1283_doctor_limits;

mod i1283_tui_throttle;

mod i1286_cargo_microvm_notice;

mod i1286_no_end_record_rows;

mod i1296_tests_line;

mod i1298_update_any_folder;

mod i1299_runs_q;

mod i1299_search_keeps_rows;

mod i1302_alias_sites;

mod i1302_one_stage_aliases;

mod i1304_watch_registration;

mod i1315_explorer_unknown_run;

mod i1315_start_tags_older_stage;

mod i1315_tag_cli;

mod i1316_scoped_runway;

mod i1319_workflow_files_start;

mod i1322_support_binds;

mod i1325_say_status_not_read;

mod i1325b_message_states;

mod i1331_composer_dash_prompt;

mod i1331_prompt_file_start;

mod i1332_doctor_rows;

mod i1349_review_group;

mod i1350_watch_until;

mod i1354_check_result_say;

mod i1354_composer_check_wait;

mod i1355_silence_start;

mod i135_models_routes;

mod i1360_closed_admission_words;

mod i1360_say_after_seal;

mod i1362_ended_on_model;

mod i1363_watch_once_row;

mod i1364_watch_events;

mod i1365_required_base_start;

mod i1400_allow_attached_secrets_start;

mod i1366_watch_final_message;

mod i1367_json_errors;

mod i1368_watch_sessions;

mod i1369_memory_watch;

mod i1370_uncertain_start;

mod i1384_loaded_route_watch;

mod i1385_final_message_list_follow;

mod i1387_ham_accept_retry;
mod i1393_say_fetch_branch;

mod i1393_stage_result;
mod i1525_throttled_calls;

mod i54_link_credential_expiry;

mod i1399_continue_carry_cli;

mod i1402_lost_sessions;

mod i1396_watch_acting;

mod i1413_delivery_line;

mod i16c_composer_context;

mod i1415_scratch_cleanup;

mod i1422_check_compute;

mod i1423_watch_card_resume;

mod i1437_review_start_commit;

mod i1432_empty_attach_start;

mod i1477_runs_json_question;

mod i1470_doctor_fix;

mod i1470_watch_once_next;

mod i1470fix_brake_read;

mod i1475_failed_output;

mod i1472_env_credentials;

mod i1472_registry;

mod i1485_json_text;

mod i21_costs_cli;

mod i277v_other_vendor_start;

mod i454_keyboard_flags;

mod i524g_codex_choice;

mod i518_latest_composer;

mod i518_latest_config;

mod i520_new_run_layout;

mod i540_story_cmd;

mod i567b_tag_at_start;

mod i568_tag_explorer;

mod i569_tags_by_meaning;

mod i578_rules_dox;

mod i603_harness_tools_edit;

mod i683b_tests_line;

mod i683s_tests_line;

mod i757_ticket_cli;

mod i763_risk_watch;

mod i773_test_account_start;

mod i778_script_race;

mod i845_poll_rates;

mod i864_copy_late_screen;

mod i864_runs_gap;

mod i864_runs_screen_gap;

mod i864_update_revision;

mod i864n7_outside_json;

mod i864n3_stop_saved_watch;

mod i864u_blocked_tests_line;

mod i864u_stage_updating;

mod i883_old_client_cancel;

mod i883_runs_note_first_screen;

mod i883_tokens_unreported;

mod i883_watch_cancel_time;

mod i885_end_request_reads_back;

mod i885_message_notices_watch;

mod i892_server_engines;

mod i923_emptied;

mod input_bin;

mod input_cli;

mod input_wait_cli;

mod live_chat_routes;

mod live_messages;

mod mascot_art;

mod mascot_svg;

mod mascot_words;

mod message_routes;

mod model_choice;

mod no_endpoint_message;

mod output_words;

mod pack;

mod pack_run;

mod poll_load;

mod pull;

mod pull_concurrent;

mod pull_flow;

mod pull_report;

mod pull_snapshot;

mod push_cli;

mod r43_series_client;

mod r43fix_cancel_series;

mod r4b_capacity_backends;

mod report_call_sites;

mod report_card_screens;

mod resume_cli;

mod retry_start;

mod review_research_run;

mod router_cli;

mod rules;

mod rules_default_refresh;

mod rules_flow;

mod rules_shadow;

mod run_paths;

mod run_settings_paths;

mod runs_index_read;

mod runs_note_tags;

mod runs_refresh;

mod settings_screen;

mod skew;

mod stage_unresolved;

mod stand_in_event_order;

mod start;

mod test_session_watch_replay;

mod transcript;

mod transport;

mod tty_stdio;

mod tui;

mod tui_alt_enter;

mod tui_artifacts_columns;

mod tui_autoscroll;

mod tui_bell_once;

mod tui_burst;

mod tui_cancel_keys;

mod tui_chat;

mod tui_chat_name_row;

mod tui_chat_screen;

mod tui_chat_search;

mod tui_chat_search_screen;

mod tui_chat_tags_row;

mod tui_closing_question;

mod tui_composer_edit;

mod tui_composer_members;

mod tui_composer_options;

mod tui_confirm_notice;

mod tui_continue;

mod tui_continue_target;

mod tui_copy;

mod tui_copy_export_screen;

mod tui_direct;

mod tui_download_focus;

mod tui_draw_budget;

mod tui_editor_screen;

mod tui_engine_config_card;

mod tui_engines;

mod tui_export;

mod tui_followup_link;

mod tui_goal_brake;

mod tui_goal_card;

mod tui_handoff;

mod tui_head;

mod tui_head_config;

mod tui_history;

mod tui_history_screen;

mod tui_input;

mod tui_input_box;

mod tui_input_editor;

mod tui_input_marks;

mod tui_input_selection;

mod tui_keys;

mod tui_link_copy;

mod tui_links;

mod tui_markdown;

mod tui_markdown_screen;

mod tui_mascot_screen;

mod tui_matchrow;

mod tui_model;

mod tui_model_fallback;

mod tui_mouse;

mod tui_mouse_command;

mod tui_mouse_screen;

mod tui_name_poll;

mod tui_needs_you_open;

mod tui_open_fallback;

mod tui_openbox;

mod tui_openbox_names;

mod tui_paste_events;

mod tui_paste_placeholder_screen;

mod tui_phase_shown;

mod tui_popup_chip;

mod tui_push_slot;

mod tui_repaint;

mod tui_repaint_cost;

mod tui_repaint_keys;

mod tui_result_card;

mod tui_retry;

mod tui_router;

mod tui_runs_key_label;

mod tui_runs_names;

mod tui_runs_screen;

mod tui_runs_scroll;

mod tui_runs_tags_index;

mod tui_runs_titles;

mod tui_runs_unresolved;

mod tui_select;

mod tui_select_screen;

mod tui_send;

mod tui_session;

mod tui_settings;

mod tui_skills_card;

mod tui_status_line;

mod tui_tags;

mod tui_tags_message;

mod tui_tags_mouse;

mod tui_tags_scroll;

mod tui_version_tag;

mod tui_w2;

mod tui_wheel;

mod ui_keys;

mod version_gateway_answers;

mod version_headers;

mod watch;

mod watch_engine_config;

mod watch_goal_brake;

mod watch_input;

mod watch_label;

mod watch_label_bound;

mod watch_skills;

mod ws;

mod i1335_runs_json_usage;

mod i1459_cli_lookup_wait;

mod i1459_stage_lookup_wait;

mod i1462_one_period;

mod i1466_watch_held;

mod i1459_dashboard_tries;

mod i1488_tests_line;

mod i1500_tests_line;

mod i1495_aws_review_switch;

mod i1490d_review_words;

mod i1490d_default_paths;

mod i1375_answer_repeats;
mod i1375_answer_screen;
mod i1375_answer_words;
mod i1375_one_story;
mod i1503_review_head_start;

mod i1507_say_across_sessions;

mod i1507_box_across_sessions;

mod i1509_frame_writers;
mod i1512_cancelled_run_readers;

mod i1509_unseen_questions;

mod i1516_tests_line;

mod i1527_report_after;

mod i1504_not_started;
mod i1527_report_shown;

mod i1544_full_repository;
mod i637_machine_shown;

mod i1502_model_region;

mod i1548_one_run_read;
