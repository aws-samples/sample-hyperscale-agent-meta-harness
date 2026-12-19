//! Wire types shared by every harness component: event envelope, `/v1` and `/internal` API types, store
//! items, the model catalog row, evidence records, engine profiles, the direct-run contract, the tool
//! table of the harness's tool server ([`tools`]) and the AgentCore Runtime contract.
//!
//! The crate does no I/O. [`export`] renders the contract artifacts under `schemas/`; the
//! `export-schemas` binary writes them.

/// The `accounts.json` selection rule the build script applies.
pub mod accounts;
pub mod api;
/// The header of a git bundle: the commit of a ref, what the bundle needs and the heads it names.
pub mod bundle_header;
pub mod catalog;
pub mod common;
/// Issue 1262: decisions raised ahead, their record, event, item and route (protocol 1.83.0).
pub mod decisions;
/// Issue 1413: why the repository part of a delivered run failed (`deliveryProblem`, protocol 1.90.0) and the note of a pushed branch.
pub mod delivery_problem;
pub mod direct;
pub mod direct_attachments;
pub mod direct_base_pin;
pub mod direct_build;
pub mod direct_compute;
pub mod direct_continue;
pub mod direct_delivery;
pub mod direct_engine_config;
pub mod direct_fetch_branches;
pub mod direct_flow;
pub mod direct_goal;
pub mod direct_input;
pub mod direct_limits;
pub mod direct_memory_guard;
pub mod direct_read_repos;
pub mod direct_recovery;
pub mod direct_request;
pub mod direct_review;
pub mod direct_skills;
pub mod direct_uploads;
pub mod engine_profile;
pub mod envelope;
pub mod evidence;
pub mod export;
pub mod goal;
pub mod image_rows;
pub mod limits;
pub mod messages;
/// Protocol 1.86.0 (issue 1281): the approved model list of a run and the model a message asks for.
pub mod model_choice;
pub mod orchestration;
pub mod output_pins;
/// Protocol 1.84.0: the checks, codes and words of the members declared before their features are built.
pub mod planned;
pub mod research;
/// The exact-copy rule for stored third-party files.
pub mod research_copy;
/// Protocol 1.90.0: a person's decision on a run's advisory risk report, its routes, item and calibration count.
pub mod risk_decision;
pub mod runtime;
/// The rules of every secret scan of the harness (issue 1342): gitleaks' defaults plus allowlists for the generic rule only.
pub mod secret_scan;
pub mod session_watch;
/// Protocol 1.90.0 (issue 1399): the inputs a run was started with that a follow-up keeps.
pub mod start_inputs;
pub mod store;
pub mod target;
pub mod test_report;
pub mod tools;
pub mod transcript;

/// Protocol version; bump it with any contract-artifact change after the 80% checkpoint.
pub const PROTOCOL_VERSION: &str = env!("CARGO_PKG_VERSION");
