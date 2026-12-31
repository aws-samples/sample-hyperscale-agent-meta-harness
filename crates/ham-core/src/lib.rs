//! `ham` client state: reducers over control-plane events and the command parser.
//!
//! Renderer-free: no terminal, network or AWS code lives here. The crate holds no agent
//! logic and no local state of its own beyond the user's own files and the artifacts it downloads: the client file `config.toml` (whose
//! keys are the rows of `settings`), the rules and skills directories with the nudge file, and one file for each engine in `engines/`
//! (`engine_file`), all under `~/.config/ham/` (invariant 5).

pub mod acting;
pub mod agents;
pub mod alert;
pub mod allowlist;
pub mod artifact_ready;
pub mod attachments;
pub mod backends;
pub mod cancel_note;
pub mod chat;
pub mod command;
pub mod config;
pub mod config_dir;
pub mod config_edit;
pub mod config_write;
pub mod container_signals;
/// Issue 1399: what `ham continue` keeps of the run it continues.
pub mod continue_inputs;
pub mod costs;
pub mod decisions;
/// Issue 1413: the line of a run whose repository delivery failed (`deliveryProblem`).
pub mod delivery_problem;
pub mod delivery_words;
pub mod download;
pub mod editor;
pub mod engine_config_card;
pub mod engine_file;
pub mod engines;
pub mod envnames;
pub mod events_view;
pub mod exit;
pub mod failover;
pub mod followup;
pub mod goal_card;
pub mod gzip;
pub mod head;
/// Issue 1466: the one rule of a run the stage holds, for `ham runs` and `ham watch`.
pub mod held;
pub mod help;
pub mod history;
pub mod input;
pub mod limits;
pub mod lost_session;
pub mod messages;
pub mod meters;
pub mod models;
pub mod notice;
pub mod older_worker;
pub mod pack;
pub mod paste;
pub mod poll;
pub mod prompt_source;
pub mod prompthelp;
pub mod push;
pub mod redact;
pub mod registry;
pub mod render;
pub mod repo_names;
pub mod report_progress;
pub mod request;
pub mod resume;
pub mod retry;
pub mod review;
/// Issue 1349: the review group of a run, the pure side of `ham review <runId>` and `ham review <runId> --findings`.
pub mod review_group;
/// Issue 763: the lines `ham risk` and `ham watch` print of a run's risk decisions and the activation gate of `[risk]`.
pub mod risk_decision;
pub mod route_list;
pub mod router;
pub mod rules;
pub mod run_index;
pub mod runfilter;
pub mod runname;
pub mod runsearch;
pub mod runtag;
pub mod runway;
pub mod rust_machine;
pub mod sanitize;
pub mod saved_copy;
pub mod search;
pub mod secret_repair;
pub mod series;
pub mod session_end;
pub mod session_watch;
pub mod settings;
pub mod sharing;
pub mod skills;
pub mod skills_card;
pub mod snapshot;
pub mod state;
pub mod storage_notice;
pub mod stored;
pub mod story;
pub mod tables;
pub mod tagexplore;
#[path = "../../harness-core/src/throttle.rs"]
pub mod throttle;
pub mod ticket;
pub mod transcript;
pub mod update;
pub mod utility;
