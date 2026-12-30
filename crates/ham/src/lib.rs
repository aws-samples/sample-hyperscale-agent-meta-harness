//! The `ham` thin client: SigV4-signed `/v1` calls over hyper and rustls, the argv
//! start form, `ham watch`, `ham pull`, `ham clone`, `ham push`, `cancel`, `pr`, `runs`, `link` and `doctor`, and the Ratatui TUI. State, reducers, the parser, the
//! download plan and renderings live in `ham-core`; this crate adds the terminal, network and AWS
//! credential code and holds no agent logic (invariant 5). `rules_cmd` is `ham rules` and the reading of the user's rules
//! directory for a direct run, and `config_cmd` is `ham config` and `ham models` (the config file and the model list; the model
//! choice is `ham_core::models`). `shell` and `ws` hold the AgentCore command shell's framing, endpoint rule and constants.

/// The terminal library the TUI reads events with, re-exported so that a test of the TUI reads the bytes its driver sends
/// through the very crate and features `ham` uses, without a second dependency edge.
pub use crossterm;

pub mod api;
mod api_multi;
pub mod awscli;
pub mod awsprofile;
pub mod backends;
pub mod chat_routes;
pub mod cli;
pub mod clone;
pub mod commands;
pub mod config_cmd;
pub mod costs_cmd;
pub mod decisions_cmd;
pub mod doctor;
pub mod emptied;
pub mod engine_cmd;
pub mod findings;
pub mod flow;
pub mod http;
pub mod https;
pub mod json_error;
pub mod lifecycle_cmd;
pub mod link;
pub mod message_routes;
pub mod message_states;
pub mod open;
pub mod output;
pub mod pull;
/// Issue 1544: the open pull requests of the stage's repositories.
pub mod pull_requests;
pub mod push;
pub mod report;
/// Issue 1349: `ham review <runId>` and `ham review <runId> --findings`, the calls of a review group.
pub mod review_group;
/// Issue 763: `ham risk record` and `ham risk calibration`.
pub mod risk_cmd;
pub mod rules_cmd;
pub mod session_watch;
pub mod sharing;
pub mod shell;
pub mod sigv4;
pub mod snapshot_cmd;
pub mod start;
pub mod story_cmd;
pub mod ticket_cmd;
pub mod tty;
pub mod tui;
pub mod update;
pub mod version;
pub mod watch;
pub mod ws;
