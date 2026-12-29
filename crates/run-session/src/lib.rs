//! The `run-session` Lambda of a direct run.
//!
//! One run is one Cline session in one AgentCore microVM. The Step Functions machine `hamh-direct-run`
//! (`statemachines/direct.asl.json`) sequences the work and this Lambda decides every step the machine only routes:
//!
//! | op | what it does |
//! | --- | --- |
//! | [`prepare`](ops::Op::Prepare) | reads the run and its stored request, refuses what can never run, builds the repository-gateway payloads |
//! | [`next-slice`](ops::Op::NextSlice) | decides how the slice that ended ended and whether another follows: stops its machine, plans the next slice from the best head it left |
//! | [`pause-wait`](ops::Op::PauseWait) | stores the task token and the pause id of the run machine's callback wait `PauseCheck` on the Run item, only while no cancel is recorded, and returns: the pause before a new session holds no Lambda (issue 1420, [`pause`]) |
//! | [`pause-check`](ops::Op::PauseCheck) | the pause of the definition before: waits part of it in steps of at most 30 s with the run's cancel check after each, for an execution that started on that definition (issue 1420, [`pause`]) |
//! | [`plan-delivery`](ops::Op::PlanDelivery) | picks the head (the final bundle, else the last snapshot), the outcome and its label; builds the validate, pull request and package payloads |
//! | [`finalize`](ops::Op::Finalize) | publishes the delivery events, moves the run to `complete`, stops the session (and deletes an Instances session's provider session) |
//! | [`plan-repair`](ops::Op::PlanRepair) | after a validation refused for secret findings alone, plans the run's one repair session, whose first prompt names the findings; otherwise answers no repair |
//! | [`mark-blocked`](ops::Op::MarkBlocked) | ends a run that delivered nothing: `blocked` with the reason |
//! | [`hold-check`](ops::Op::HoldCheck) | one look of the hold machine at a held run (issue 1145): `wait` with the time of the next look, `start` after the one write that takes its condition off, or `done`, blocking it when the run it waits for ended without delivering ([`hold`]) |
//! | [`name-run`](ops::Op::NameRun) | asks the utility model for the 5 to 7 word name of the run and stores it on the run's search item, and, when `UTILITY_PURPOSES` lists `run-tags`, for its topic and tech tags ([`tag_run`]); the machine does not wait for it |
//! | [`help-prompt`](ops::Op::HelpPrompt) | asks the utility model once for a clearer wording of a prompt and answers the suggestion; it has no run and stores nothing ([`help_prompt`]) |
//! | [`score-risk`](ops::Op::ScoreRisk) | asks the utility model once for bounded scores and evidence of the judged dimensions of the fixed risk report and writes the record the packager merges; every fault is uncertainty, never an error |
//! | `run-ended` (EventBridge) | clears a run whose execution ended ABORTED, FAILED or TIMED_OUT and stops its session |
//!
//! The harness never judges the work. The label of a run is agentd's: `Cline reported done` only when Cline said so,
//! else `Cline stopped: <reason>` ([`harness_protocol::direct::DirectOutcome::label`]); nothing here writes
//! "verified", "tested", "gated" or "evaluated" about the code.
//!
//! The AWS adapters in [`aws`] are the only code that calls AWS. Everything else is generic over the ports in
//! [`ports`], so the tests run the real ops over in-memory fakes and the real ASL definition over a walker.

pub mod aws;
pub mod compute;
pub mod earlier;
pub mod error;
pub mod events;
pub mod finalize;
pub mod help_prompt;
pub mod hold;
pub mod index;
pub mod lambda;
pub mod messages;
pub mod name_run;
pub mod ops;
pub mod pause;
pub mod pinned;
pub mod plan_delivery;
pub mod planning_wait;
pub mod ports;
pub mod prepare;
pub mod recover;
pub mod repair;
pub mod report_after;
pub mod report_session;
pub mod risk_model;
pub mod run_ended;
pub mod series;
pub mod slices;
pub mod stage_reads;
pub mod stage_values;
pub mod start_session;
pub mod tag_run;
pub mod tag_synonyms;
pub mod text;
pub mod utility;
pub mod wiring;

pub use error::RunSessionError;
pub use ops::{Config, Deps, Op};
