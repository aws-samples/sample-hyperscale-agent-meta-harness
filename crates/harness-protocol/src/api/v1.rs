//! Public API `/v1` request and response bodies.

use crate::catalog::{CatalogRow, ExcludedModel};
use crate::common::{Engine, Protocol, RunKind, Usage};
use crate::envelope::Envelope;
use crate::goal::{GoalPhase, GoalStatus};
use crate::store::ArtifactKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::common::{ApprovalDecision, BudgetLimit};
pub use crate::target::RunTarget;

/// One file of a `--rules <dir>` upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleFile {
    pub path: String,
    pub sha256: String,
    pub content: String,
}

/// The user's nudge file (`~/.config/ham/continue.md`): the text agentd sends as a follow-up prompt when Cline
/// ends a turn without saying it is done, and how many times it may. `ham` splits the file's optional frontmatter
/// (`max_nudges`) from its body; `sha256` is over `text`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinueSettings {
    pub text: String,
    pub sha256: String,
    /// 0 turns the nudge off; the harness stops after this many nudges.
    pub max_nudges: u32,
}

/// `POST /v1/direct/runs` (with an `Idempotency-Key` header; protocol 1.29.0): the run passes the user's prompt,
/// unchanged, to Cline on ONE model, with the user's rules and no planner, roles, gates or evaluator of the harness. Served
/// only by the `direct` stage. A member that is not here is refused, not ignored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartDirectRunRequest {
    /// Sent to Cline as typed: no trimming, no wrapping.
    pub prompt: String,
    pub target: RunTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Protocol 1.89.0 (issue 1365): the commit the tip of `baseRef` must be when the run starts, from `ham ... --base <branch>@<commit>`:
    /// 40 lowercase hex characters ([`crate::direct::required_base_sha_ok`]). control-api answers 400 `invalid-base` for another form and
    /// for the member without `baseRef`, beside a target other than an existing repository, beside `continueFrom` or beside `schedule`, except in
    /// a review of a later commit, which sends both (issue 1503: the `s3-only` target, `baseRef` `harness/<runId>` of the run it reviews), and
    /// stores it on the Run item. The repo-gateway compares the tip it fetched with it before it writes the run's base bundle and refuses a
    /// tip that differs, so the run is blocked before any session starts and the engine makes no model call (the utility model may already
    /// have named the run); the stage runs when the run starts, so a held run is checked then. Absent (the default, and what every older client sends) starts from the tip as it is and is left out of the stored request, so a
    /// request without it is byte for byte a request of 1.88.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_base_sha: Option<String>,
    /// An `id` of the static model list (`engine/catalog/models.json`); anything else is 422 `unknown-model`.
    pub model: String,
    /// Protocol 1.96.0: the inference Region the run calls `model` in, from `--model-region` or `run.model_region`: the row's own `region` or one of
    /// its `moreRegions` with a passing smoke record; any other is 422 `model-region-not-offered`, before anything is written. It holds for every session
    /// of the run, a resume and a retry; a switch goes only to a model with a record in that Region. Absent means the row's first Region and is left out
    /// of the stored request, so a request without it is byte for byte a request of 1.95.0. A stage that predates the member refuses a request that
    /// holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_region: Option<String>,
    /// The user's rules, a flat list of `.md` files (`ham_core::rules` validates them); they become Cline's global rules.
    #[serde(default)]
    pub rules: Vec<RuleFile>,
    /// The user's nudge file; absent, agentd uses its built-in text and count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudge: Option<ContinueSettings>,
    /// Protocol 1.37.0: how many seconds the session may wait for the user's answer when Cline fails or gives up. Absent means 0: no
    /// wait, the run ends at the stop as before (scripts, the release gate and old clients send none). An interactive `ham` sends
    /// [`crate::direct::DEFAULT_CLIENT_INPUT_WAIT_S`] (1,800). 1 to [`crate::direct::MAX_INPUT_WAIT_S`]; 0 is never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_wait_s: Option<u32>,
    /// Protocol 1.90.0 (issue 1354): the most seconds the run waits, at its last seal, for one check result from its owner (`ham ...
    /// --check-wait <minutes>`, `run.check_wait_minutes`). The run saves a copy of its candidate head first and names it in a `turn.progress`
    /// event of kind `check-wait`; a passed result for that head lets the run deliver it, a failed one returns the run to work. The product
    /// submits no check itself. 1 to [`crate::direct::MAX_INPUT_WAIT_S`] ([`crate::direct::check_wait_s_ok`]); control-api answers 400 for
    /// another value and drops 0. Absent (the default, and what every older client sends) means no hold, and the request is byte for byte one
    /// of 1.89.0. A worker image that predates the member does not read it, and the stage waits for one that does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_wait_s: Option<u32>,
    /// Protocol 1.38.0: the skills the engine may load on demand, folders of files that agentd writes beside the rules (outside the
    /// repository). At most [`crate::direct::MAX_SKILLS`] skills, with no limit on the files of a skill or their size; [`crate::direct::check_skills`]
    /// is the one validator of `ham`, control-api and agentd. The request as a whole is held to [`crate::direct::MAX_REQUEST_BYTES`]. Empty
    /// (the default, and what an old client sends) is left out of the stored request, so an agentd image that predates the member can still parse it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<crate::direct::Skill>,
    /// Protocol 1.39.0 (the configuration program): the user's settings for the engine, typed values read from the engine's TOML file on the Mac
    /// (`~/.config/ham/engines/<engine>.toml`); comments never leave the Mac. [`crate::direct::check_engine_config`] is the one check that `ham`,
    /// control-api (400 `invalid-engine-config`) and agentd all call. Absent (the default, and what every client without an engine file sends) is
    /// left out of the stored request, so a request that keeps the defaults is byte for byte the request of protocol 1.38.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_config: Option<crate::direct::EngineConfig>,
    /// Protocol 1.38.0: start from the head an earlier run delivered (`ham continue`). Accepted with the `s3-only` target and no
    /// `baseRef`, or with the CodeCommit repository the source run used; control-api stores the delivered head it resolved in `headSha`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_from: Option<crate::direct::ContinueFrom>,
    /// Protocol 1.38.0: the user's research switch. Absent means the stage default, which is on; `ham run --no-research` sends
    /// `{"enabled": false}`. `run-session` writes the answer into the run's policy row, which the research route reads on every call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research: Option<crate::research::ResearchOptions>,
    /// Protocol 1.38.0: `false` switches the clean-checkout test report off for this run. Absent (the default) and `true` leave it on;
    /// only `false` is ever sent or stored, so a request that keeps the default is byte for byte the request of an older client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_tests: Option<bool>,
    /// Protocol 1.41.0: the seconds one command of the clean-checkout test report may run, from the user's `run.report_command_minutes`.
    /// Absent (the default, and what every client without the setting sends) leaves the stage's own limit, 300 s unless the stage says
    /// otherwise, and is left out of the stored request. [`crate::direct::report_step_s_ok`] is the one check: 1 to
    /// [`crate::direct::MAX_REPORT_STEP_S`]; control-api answers 400 outside it and agentd checks again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_step_s: Option<u32>,
    /// Protocol 1.69.0: the user's own test command file for the clean-checkout test report of this run (`ham ... --test-command <file>`), sent
    /// unread in the form of `.ham/test-command` (`setup:` marks an install line, `#` a comment). The worker runs its commands in place of the
    /// tree's `.ham/test-command` and every other source for that run. Absent (the default) leaves the report's own order and is left out of the stored
    /// request. [`crate::direct::check_test_command`] is the one check of `ham`, control-api (400 `invalid-test-command`) and the worker. A
    /// stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command: Option<String>,
    /// Protocol 1.38.0: the user's goal-loop switch. Absent means the stage default, which is on; `ham ... --goal off`
    /// sends `{"enabled": false}` and agentd then places nothing for the engine's goal plugin and starts no loop. `--goal on` sends
    /// `{"enabled": true}`, which is the stage default said out loud.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<crate::direct::GoalOptions>,
    /// Protocol 1.38.0: what a delivered copy of a stored third-party file does. Absent means `block` (the run ends
    /// without a zip); `ham ... --allow-third-party` sends `allow`, which `run-session` passes to the bundle validator. `block` (what another
    /// client may send) is the same as no member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub third_party: Option<crate::research::ThirdPartyMode>,
    /// Protocol 1.38.0: files of the user's own that Cline reads as context, written by agentd read-only into
    /// `context/attachments/` outside the work tree. No limit on the number of items or their size; [`crate::direct::check_attachments`] is the one
    /// validator of `ham`, control-api and agentd. The request as a whole is held to [`crate::direct::MAX_REQUEST_BYTES`]. An item of no byte is valid (protocol 1.91.0, issue 1432). Empty (the default, and what an old client sends) is left out of the stored request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::direct::Attachment>,
    /// Protocol 1.90.0 (issue 1400): `true` lets a run go on when the scan of its attached files finds a line the delivery's secret scan would
    /// flag (`ham ... --allow-attached-secrets`). Before the engine starts, agentd scans the files of `attachments` and `uploads` with the
    /// delivery's scanner and rules; without the member a finding ends the run "did not start" with one sentence that names each file, line
    /// and rule, never the matched text. With it the scan still runs and its findings are recorded as a notice. `true` is the only value that
    /// is sent; absent (the default) is left out, so a request without it is byte for byte a request of 1.89.0. A stage that predates the
    /// member refuses a request that holds it. The notice is one `turn.progress` event of kind `attachment-secrets`: `findings` (`file`,
    /// `line`, `rule`) with `allowed: true`, or `notRun` with why the scan did not run, and the optional `notRead` (`file`, `why`: `binary`,
    /// `larger than 512 MiB`, git's big-file threshold, or `a name the scanner skips`; at most 20, `notReadCount` counts them all), the files
    /// the scanner does not read, which are never counted as scanned and never refuse the run. A clean or refused set with such files writes
    /// the event with `notRead` alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_attached_secrets: bool,
    /// Protocol 1.44.0: the user's switch for the review round and, when the user has a review file, its body. Absent means the stage
    /// default, which is on; `ham` sends the member only when `run.review_round` is `off` or `~/.config/ham/review.md` exists.
    /// [`crate::direct::check_review`] is the one check of `ham`, control-api (400 `invalid-review`) and agentd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<crate::direct::ReviewOptions>,
    /// Protocol 1.45.0: the user's choice of machine for the session, `microvm` or `instances`. Absent means the stage's own policy
    /// (what `auto` means too); `ham` sends the member only for the two explicit words, so a user who never sets `run.compute` sends the request
    /// of an older client. The request type refuses an unknown word before anything is stored. The choice made at session start is recorded on
    /// the Agent item and does not change for the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute: Option<crate::direct::ComputeOptions>,
    /// Protocol 1.48.0: the user's switches for the build defaults of the session (cargo without debug information, cargo without
    /// incremental state, `target/` on the exclude list). Absent means all three are on; `ham` sends only the members the user turned off
    /// (`false`), so a user who never sets one sends the request of an older client. The request type refuses an unknown member before anything is
    /// stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<crate::direct::BuildOptions>,
    /// The most seconds the run may use in all, across the sessions it renews itself into. Absent (the default, and what every client
    /// without the setting sends) means [`crate::direct::DEFAULT_MAX_RUN_S`] and is left out of the stored request. [`crate::direct::max_run_s_ok`]
    /// is the one check: [`crate::direct::MIN_MAX_RUN_S`] to [`crate::direct::MAX_MAX_RUN_S`]; control-api answers 400 outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_run_s: Option<u32>,
    /// per-run values for limits of the worker that were stage settings only: the interrupts each session may
    /// make, the questions and fresh sessions a run may have and the research material budgets. Absent (the default, and what every client
    /// without a setting sends) keeps the stage's values and is left out of the stored request. [`crate::direct::check_limits`] is the one check; control-api answers 400
    /// `invalid-limits` outside the ranges and agentd checks again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<crate::direct::RunLimits>,
    /// The engine that runs the session, the name of an engine profile (`cline`, `opencode`). Absent (the default, and what every client
    /// that does not choose sends) means Cline and is left out of the stored request, so a request that keeps the default is byte for byte the request of
    /// protocol 1.57.0. control-api refuses a name that has no profile in the build, and an (engine, model) pair with no smoke record for that engine, with 422;
    /// `engineConfig.engine`, when present, must name the same engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// Protocol 1.59.0: the user agrees to AWS data review for this run: AWS keeps its prompts and answers inside AWS for up to 30 days and may review
    /// them, because the model's provider requires that review; they are not sent to the provider. Only `true` is ever sent (`ham` sends it when `run.provider_sharing` is on); absent, the default and what every older client sends, is left
    /// out of the stored request. A model whose row has `requiresProviderSharing` is refused (400 `provider-sharing-required`) without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_sharing: Option<bool>,
    /// Protocol 1.60.0: the seconds between two looks of the worker at the work tree for a copy of the run's work, from the user's
    /// `run.copy_every_seconds` or `run.copy_every_minutes`. Absent (the default, and what every client without the setting sends) means
    /// [`crate::direct::DEFAULT_SNAPSHOT_EVERY_S`], 15 seconds since protocol 1.61.0,
    /// and is left out of the stored request. [`crate::direct::snapshot_every_s_ok`] is the one
    /// check: [`crate::direct::MIN_SNAPSHOT_EVERY_S`] to [`crate::direct::MAX_SNAPSHOT_EVERY_S`]; control-api answers 400 outside it, for 0 too, because
    /// a request cannot switch the copies off. run-session checks the stored value again and writes it into the invocation of every session of the
    /// run. The copy after a tool call that changed the tree and the copy when the engine has stopped do not move with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_every_s: Option<u32>,
    /// Protocol 1.88.0 (issue 1355): the seconds Cline may go without output before the harness cancels the prompt, for this run, from the
    /// user's `run.silence_minutes` or `--silence-minutes`; Cline's own limit on one silent model request is this value less 120 s. Absent
    /// (the default, and what every older client sends) means the stage's value, `HAMH_PROVIDER_SILENCE_S` or 900 s, and is left out of the
    /// stored request, so a request without it is byte for byte a request of 1.87.0. [`crate::direct::request_provider_silence_s_ok`] is
    /// the one check: [`crate::direct::MIN_REQUEST_PROVIDER_SILENCE_S`] to [`crate::direct::MAX_PROVIDER_SILENCE_S`]; control-api answers
    /// 400 outside it, and run-session checks the stored value again and writes it into the invocation of every session of the run, over
    /// the stage's value. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_silence_s: Option<u32>,
    /// Protocol 1.90.0: how far back the evidence that a command is running reaches for the stop rule of this run, in seconds,
    /// from the user's `run.command_window_minutes`: a job whose CPU comes in bursts still counts as running when it used the stage's rate
    /// over this time. 0 judges each sample interval alone. Absent (the default, and what every older client sends) means the stage's
    /// `AGENTD_GOAL_COMMAND_WINDOW_S`, else the longer of the run's stall window and 30 minutes, and is left out of the stored request, so a
    /// request without it is byte for byte a request of 1.89.0. [`crate::direct::command_window_s_ok`] is the one check: 0, or
    /// [`crate::direct::MIN_COMMAND_WINDOW_S`] to [`crate::direct::MAX_COMMAND_WINDOW_S`]; control-api answers 422 outside it. It is a member of
    /// the request, not of `goal`. A worker image that does not read the member (1.89.0) reports it unread and never runs such a run with the
    /// stage's window: the start waits until the stage serves a worker that reads it, and a run pinned to such an image is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_window_s: Option<u32>,
    /// Protocol 1.62.0: `false` switches off the harness's block on how the run delivers, from the user's `run.delivery_note`. The
    /// worker otherwise writes the block before the first prompt of every session and of a fresh chat inside a session. With `false` the engine
    /// is told nothing about the delivery and the first words it reads are the ones of protocol 1.60.0. Absent (the default) and `true` leave
    /// the block on; only `false` is ever sent or stored, so a request that keeps the default is byte for byte the request of protocol 1.61.0.
    /// The worker reads the member of the stored request ([`crate::direct::delivery_to_say`]); a worker image that predates the member refuses
    /// a stored request that holds it, and tells the engine nothing about the delivery of a request that does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<bool>,
    /// Protocol 1.86.0 (issue 1319): `true` lets the delivery of a run to a repository take files under `.github/workflows/`: the bundle
    /// validator delivers such a change and reports it, the pull request description and EVIDENCE.md name each file, and the worker tells
    /// the engine that the pull request takes them. The root `buildspec.yml` stays refused. `ham` sends it for the user's
    /// `run.delivery_workflow_files = true`; control-api stores `true` when the request or the stage's `HAMH_DELIVERY_WORKFLOW_FILES` says
    /// so for a repository target, and stores no member otherwise (`false`, absent, a zip run). So a request and a stored request that keep
    /// the default are byte for byte those of the version before. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_workflow_files: Option<bool>,
    /// Protocol 1.63.0: `false` switches off reading a stopped session's storage back, from the user's `run.recover_after_stop`.
    /// Otherwise, when a session of the run is stopped from outside or stops answering, the service reads that session's own storage
    /// back before the next session starts and uses those files when the checks leave no doubt, and a stop the worker hears of ends the
    /// wait for the session early. With `false` the service makes no read and does not act on the worker's notice: the session is called
    /// lost after [`crate::direct::SESSION_LOST_AFTER_S`] seconds and the next one starts from the last saved copy, as in the releases
    /// before. Absent (the default) and `true` leave it on; only `false` is ever sent or stored, so a request that keeps the default is
    /// byte for byte the request of protocol 1.62.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recover_after_stop: Option<bool>,
    /// Protocol 1.81.0: `false` switches off the one repair attempt the harness starts itself when the delivery gate refused
    /// the run for secret findings alone, from the user's `run.secret_repair`. Absent (the default) and `true` leave it on; only `false`
    /// is ever sent or stored, so a request that keeps the default is byte for byte the request of protocol 1.80.0. A stage that predates
    /// the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_repair: Option<bool>,
    /// Protocol 1.64.0: whether the worker takes the lifecycle records of the run a follow-up continues out of the work tree
    /// before the first prompt. Absent (the default), the worker keeps them, as the releases before did, so a request without the member
    /// is byte for byte the request of protocol 1.63.0. `true`, in a request that holds `continueFrom`, takes every file that only runs of
    /// the product wrote in the lifecycle and research folders of `.ham` (the goal card, the run log, the red records, the research notes
    /// and any script a run kept there) out of the work tree in a commit of its own; they stay in the history of the code and in the
    /// earlier run's zip. `false` keeps them: a client sends it for
    /// the user's `run.remove_earlier_records = false`. In a request without `continueFrom` the worker
    /// takes the same files out of the head the run started on unless the member is `false`: that head can hold an earlier run's card
    /// with no link to that run, on a branch into which an earlier run's pull request was merged or on `harness/<runId>`; a file a person
    /// committed stays, a squash merge among them ([`crate::direct::removes_records_at_start`] is the one rule the worker reads). Two
    /// values are ever stored. control-api is the
    /// only writer of `true`: it stores it for the start of a follow-up of a run that reported done, by its own rule, and never copies a
    /// client's `true`. The user's `false` is stored as sent, in a follow-up and in a first request. Every other request is stored without
    /// the member: a resume, a follow-up of a run that did not report done, a first request that keeps the default. A worker image that
    /// predates the member refuses a stored request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_earlier_records: Option<bool>,
    /// Protocol 1.68.0: the user's settings of the worker's memory guard, which ends the command of the engine that holds
    /// the most memory when the session machine runs low, so that the session does not go silent. Absent (the default) leaves the
    /// guard on with its defaults; `ham` sends only what the user set (`enabled` only as `false`), so a request that keeps the
    /// defaults is byte for byte the request of protocol 1.65.0. [`crate::direct::check_memory_guard`] is the one check of `ham`,
    /// control-api (400 `invalid-memory-guard`) and the worker: a number outside its bounds is refused, never moved to a bound.
    /// The worker reads the member of the stored request; a stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_guard: Option<crate::direct::MemoryGuardOptions>,
    /// Protocol 1.70.0: the resumes on the route the user chose after the engine's own idle timeout (error -32603 `The operation timed
    /// out.`), before the worker switches to the next route of the run; 0 to [`crate::direct::MAX_IDLE_TIMEOUT_RETRIES`]. Absent (the
    /// default) means [`crate::direct::DEFAULT_IDLE_TIMEOUT_RETRIES`]; `ham` sends the user's `run.idle_timeout_retries` only when it is
    /// not the default, so a request that keeps the default is byte for byte the request of protocol 1.69.0. The stage's own retry
    /// count bounds it; every other failure keeps that count, and so does a run with one route. [`crate::direct::idle_timeout_retries_ok`]
    /// is the one check of `ham`, control-api (400 `bad-request`) and the worker. A stage that predates the member refuses a request
    /// that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_retries: Option<u32>,
    /// Protocol 1.71.0: repositories the run reads besides its own (`ham ... --read cc:<name>[@<branch>]`). The repo-gateway stages each one
    /// with the checks a target gets and the worker checks it out read-only beside the work tree, listed in the attachments index; nothing of it
    /// is delivered. [`crate::direct::check_read_repos`] is the one check of `ham`, control-api (400 `invalid-read-repos`), the repo-gateway
    /// and the worker; it has no count or size of its own (the request's one limit holds). Empty (the default) is left out, so a request
    /// without it is byte for byte the request of 1.70.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_repos: Vec<crate::direct::ReadRepo>,
    /// Protocol 1.71.0 (issue 1145): the condition of a held run. With it the stage writes the run and holds it, and starts it itself
    /// under its own roles at the time, or when the named run has delivered; without it (the default) the run starts at once, and the
    /// request is byte for byte the request of protocol 1.70.0. [`crate::direct::start_when_refusal`] is the one shape check of `ham`
    /// and control-api (400 `bad-request`). control-api keeps the member out of the stored request object (the worker never reads it)
    /// and on the Run item. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_when: Option<StartWhen>,
    /// Protocol 1.73.0 (issue 1151): `false` switches off the move to another model of the same vendor after the provider's content filter
    /// blocked a response, from the user's `run.content_filter_switch`. Otherwise the worker answers such a block with no resume on the
    /// blocked model and switches the session to the first failover route, in the request's order, of another model of the same vendor.
    /// With `false` the run ends on the provider, as in the releases before. Absent (the default) and `true` leave the switch on; only
    /// `false` is ever sent or stored, so a request that keeps the default is byte for byte the request of protocol 1.70.0. A stage that
    /// predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_filter_switch: Option<bool>,
    /// Protocol 1.79.0 (issue 1198): `false` switches off the one more try on the same model at the reasoning effort `high` after the
    /// provider's content filter blocked a response at `xhigh` or `max`, from the user's `run.content_filter_lower_effort`. Otherwise
    /// the worker tries the blocked model once more at `high` before it moves to another model of the same vendor
    /// (`contentFilterSwitch`). Absent (the default) and `true` leave the step on; only `false` is ever sent or stored, so a request that
    /// keeps the default is byte for byte the request of protocol 1.78.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_filter_lower_effort: Option<bool>,
    /// Protocol 1.85.0: `false` switches off the step to the next vendor's model after the provider's content filter blocked every
    /// model of the vendor the run was on, from the user's `run.content_filter_other_vendor`. Otherwise the worker moves the run to the model
    /// `engine/catalog/models.json` names for the model the run chose (GPT-6.2 Sol for Claude Opus 5.5 and Claude Sonnet 5.5), records the
    /// switch and goes on. Absent (the default) and `true` leave the step on; only `false` is ever sent or stored, so a request that keeps
    /// the default is byte for byte the request of protocol 1.84.0. `contentFilterSwitch: false` ends the run at the first block and so
    /// switches both moves off. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_filter_other_vendor: Option<bool>,
    /// Protocol 1.86.0 (issue 1281): the models the run may use, as the user approved them (`run.allowed_models`). A model is on the list when
    /// the list names it or another route of it (`crate::model_choice::allows`). control-api refuses a start whose model is not on it (422
    /// `model-not-allowed`, one sentence that names the model and the list) and a message that asks for such a model; the worker leaves every
    /// route that is not on it out of the run's failover routes. [`crate::model_choice::check_allowed_models`] is the one check of `ham`,
    /// control-api (400 `invalid-allowed-models`) and the worker. Empty (the default) approves every model and is left out, so a request
    /// without it is byte for byte one of 1.85.0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_models: Vec<String>,
    /// Protocol 1.74.0: the files of `--attach` that do not fit in one request (issue 1146). `ham` puts each one at
    /// [`crate::store::s3::upload_key`] before the run starts, and the stage starts the run only when every one is there with its size; agentd
    /// checks each SHA-256 and places the files read-only with the attachments. [`crate::direct::check_uploads`] is the one check of `ham`,
    /// control-api (400 `invalid-attachments`) and agentd; a file of size 0 is valid (protocol 1.91.0, issue 1432). Empty (the default) is left
    /// out, so a request without it is byte for byte the request of 1.71.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uploads: Vec<crate::direct::Upload>,
    /// Protocol 1.75.0 (issue 1114): where the pull request of a run that started from another branch than `main` points (`run.pr_into_base`). The
    /// harness aims it at the branch the run started from, so it lists only the run's own commits; `false`, the only value that is sent, keeps it
    /// aimed at `main`. Absent (the default) is left out. In protocol 1.75.0 a request without it is therefore byte for byte a request from before
    /// 1.75.0; from 1.76.0 on such a request can still hold `keepUploads`. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_into_base: Option<bool>,
    /// Protocol 1.76.0 (issue 1157): `true` keeps the files of `uploads` in the stage's bucket after the run ends (`ham --keep-uploads`);
    /// without it the stage deletes them at the run's end, because no session of the run starts again and a retry or a resume cannot bring
    /// them to a new run. `true` is the only value that is sent; absent (the default) is left out, so a request without it is byte for byte
    /// a request from before 1.76.0. A stage that predates the member refuses a request that holds it, and keeps every upload anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_uploads: Option<bool>,
    /// Protocol 1.80.0 (issue 1193): branches of the run's own repository whose history the session's clone gets (`ham ... --repo cc:<name>
    /// --fetch-branch <branch>`), each as `refs/remotes/origin/<branch>` before the engine starts. The repo-gateway asks the repository for each
    /// one before anything is written, and a branch it lacks blocks the run before a session starts. Nothing of these refs is delivered except
    /// what the engine merges into its own branch. [`crate::direct::check_fetch_target`] is the one check of `ham`, control-api (400
    /// `invalid-fetch-branches`), the repo-gateway and the worker: at most [`crate::direct::MAX_FETCH_BRANCHES`] branches, each by the branch rule
    /// of `readRepos`, each once, and only beside a `repo` target. Empty (the default) is left out, so a request without it is byte for byte
    /// a request of 1.79.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fetch_branches: Vec<String>,
    /// Protocol 1.82.0 (issue 1245): the session of a coordinator's watch this run joins (`ham ... --session <name>`). The Run item keeps
    /// it, every summary of the run names it, and `ham watch --session <name>` reports the run's transitions until a reader acknowledges
    /// them. [`crate::session_watch::check_watch_session`] is the one check of `ham` and control-api (400 `invalid-request`). A retry and a
    /// resume of the run send the stored request, so the new run joins the same session. The name is a label: never a key, a branch or a
    /// process argument. Absent (the default) is left out, so a request without it is byte for byte a request of 1.81.0. A stage that
    /// predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_session: Option<String>,
    /// Protocol 1.84.0: the person's tags of the run from its first second, `kind:value` as `ham` normalised them (`ham run --tag`).
    /// [`crate::planned::check_start_tags`] is the one check of `ham` and control-api (400 `invalid-request`): at most 12 tags with the rules of a typed tag. Empty
    /// (the default) is left out, so a request without it is byte for byte a request of 1.83.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Protocol 1.84.0: a run that starts again on a schedule: the first start, how often it starts again and an optional end
    /// ([`Schedule`]). [`crate::planned::schedule_refusal`] is the one check of `ham` and control-api (400 `invalid-request`); a request that
    /// holds `startWhen` too is refused. The stage serves the member (row R43): the start is a held run on the held-start machinery of
    /// `startWhen`, and each start of the series holds the next one; a stage of 1.84.0 from before that answers 422 `schedule-not-served`
    /// and stores nothing. Absent (the default) is left out, so a request without it is byte for byte a request of 1.83.0. A stage that
    /// predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    /// Protocol 1.84.0: the ticket the run is for, as the person names it ([`ExternalRef`]: the tracker kind, the ticket key and
    /// an optional canonical https address). It is its own member and never a tag. [`crate::planned::external_ref_refusal`] is the one check of
    /// `ham` and control-api (400 `invalid-request`). The harness connects to no tracker. The stage serves the member:
    /// the Run item and the run's search item keep it, and a follow-up that names none takes the ticket of the run it continues; a
    /// stage of 1.84.0 from before that answers 422 `external-ref-not-served` and stores nothing. Absent (the default) is left out, so a
    /// request without it is byte for byte a request of 1.83.0. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<ExternalRef>,
    /// Protocol 1.90.0: `true` asks for the stage's test-account access for this run (`ham ... --direct --test-account`, or
    /// the user's `run.test_account`). control-api accepts it only from a caller that an `OPERATOR_PRINCIPALS` pattern covers (403
    /// `not-an-operator` otherwise) on a stage whose account-file entry carries `testAuthority` (422 `test-account-not-served` otherwise),
    /// and refuses it beside `schedule` (400 `invalid-request`), before anything is written; the Run item then stores `testAccount: true`.
    /// `true` is the only value that is sent and stored: the client sends no member for false, and control-api stores none for `false` or
    /// absent, so a request without it is byte for byte a request of 1.89.0. A resume, a retry and a follow-up never copy it: each run asks
    /// again. A stage that predates the member refuses a request that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_account: Option<bool>,
}

/// Protocol 1.84.0: when a scheduled run first starts and how often it starts again. Times are UTC in the form of the Step Functions Wait
/// state (`YYYY-MM-DDTHH:MM:SSZ`), as in [`StartWhen`]. Each start is a run of its own with the same request, whose summary names the
/// run that started the schedule (`scheduledFrom`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Schedule {
    /// The time of the first start; at most 364 days ahead ([`crate::direct::MAX_START_AHEAD_S`]).
    pub first_at: String,
    /// The seconds from one start to the next: [`crate::planned::MIN_SCHEDULE_EVERY_S`] (the hold's pause between two looks,
    /// [`crate::direct::HOLD_LOOK_AGAIN_S`]) to [`crate::planned::MAX_SCHEDULE_EVERY_S`] (the longest hold, [`crate::direct::MAX_START_AHEAD_S`]).
    pub every_s: u32,
    /// The time after which the schedule starts no run; after `firstAt`. Absent: the schedule goes on until it is cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

/// Protocol 1.84.0: the ticket a run is for. Text the person gives: the harness reads no tracker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalRef {
    /// The tracker as one word, 1 to 32 lowercase letters and digits with a letter first (`jira`, `github`, `linear`).
    pub kind: String,
    /// The ticket key as the tracker writes it, 1 to 64 letters, digits and `. _ - # /` with a letter or a digit first (`SHOP-142`).
    pub key: String,
    /// The ticket's canonical address: `https://`, at most 512 bytes, no user part, query or fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Protocol 1.71.0 (issue 1145): when a held run starts. Exactly one member: `at`, a UTC time in the form of the Step Functions Wait
/// state (`YYYY-MM-DDTHH:MM:SSZ`: whole seconds, an uppercase `T` and `Z`), or `afterRun`, the id of a run of the same caller, which the
/// held run waits for until it has delivered. A run whose named run ends without delivering does not start and says why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartWhen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_run: Option<String>,
}

/// `GET /v1/direct/models` (protocol 1.31.0; served only by the `direct` stage) and `ham models --json`: every
/// model of the static list (`engine/catalog/models.json`) and which one is the default. `POST /v1/direct/runs` accepts a
/// `model` that is the `id` of a row with `selectable` true.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    /// The `id` of the default model (Claude Opus 5.5 unless the list says otherwise).
    pub default: String,
    pub models: Vec<ModelRow>,
    /// Protocol 1.75.0 (issue 1065): the stage's own default engine, which a run uses when the user names none (no `--engine` and no
    /// `default_engine`). Left out when the stage has none, so such a list is byte for byte a list from before 1.75.0. The list allows members it does
    /// not know, so a client before 1.75.0 ignores it and keeps its built-in engine. `default` stays the default model of the default engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_engine: Option<crate::common::Engine>,
}

/// One model of the [`ModelList`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelRow {
    /// The Bedrock inference profile or model id: what a request's `model` names.
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// The short name `ham` accepts for the model (`--model sonnet`); the server accepts only the `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub protocol: Protocol,
    pub region: String,
    pub context_tokens: u32,
    pub max_output_tokens: u32,
    /// A passing smoke record exists; `false` rows are listed but refused.
    pub selectable: bool,
    pub default: bool,
    /// Protocol 1.92.0 (issue 1490): the row a run on the row's engine uses when its user names no model and the run agrees to AWS data review
    /// (`providerSharing: true`). At most one row of an engine carries it; the stage serves it only while its operator chose no default model for
    /// that engine. In the list a build ships, `default` is a model every run may use; an operator can choose a `default` that needs the agreement too.
    /// Left out when false, so every other row is byte for byte a row of 1.91.0, and a client before 1.92.0 ignores it and uses `default`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default_with_review: bool,
    /// One line to read before choosing the model; absent for most rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The engine this row is for, when it is not Cline. A row with no engine is a Cline row, so the list of a build that has only
    /// Cline rows is byte for byte the list of protocol 1.57.0. The same `id` may appear once for each engine; each row has its own smoke record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// Protocol 1.59.0: the model needs AWS data review: it runs only in an account whose Bedrock data retention mode is `aws_review` or the legacy
    /// mode `provider_data_share`, and AWS keeps the prompts and answers of a run on it inside AWS for up to 30 days and may review them; they are not sent to
    /// the provider. A start request for it needs `providerSharing: true`. Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_provider_sharing: bool,
    /// Protocol 1.82.0 (issue 1212): the tokens-per-minute quota of the row's route in the stage's own account, as the stage read it for this answer
    /// (Service Quotas, service code `bedrock`). Left out when the stage did not ask (a row without a quota code, a stage that reads no quota, and every
    /// row of the compiled list that `ham models --json` prints), so such a row is byte for byte a row of 1.81.0. A row in state `zero` is refused at a
    /// start (422 `model-quota-zero`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpm_quota: Option<ModelQuota>,
    /// Protocol 1.96.0: the model's other inference Regions, which a start can name in `modelRegion`; `region` is the first, the default. Left out when
    /// the row has one Region, so such a row is byte for byte a row of 1.95.0, and a client before 1.96.0 ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_regions: Vec<ModelRegion>,
}

/// Protocol 1.96.0: another inference Region of a [`ModelRow`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelRegion {
    pub region: String,
    /// The model has a passing smoke record in this Region; a start that names a `false` one is refused.
    pub selectable: bool,
    /// The tokens-per-minute quota of the route in this Region, as [`ModelRow::tpm_quota`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpm_quota: Option<ModelQuota>,
}

impl ModelRow {
    /// Each Region of the row, the first one first, and whether a run can use the model there.
    pub fn regions(&self) -> impl Iterator<Item = (&str, bool)> {
        let more = self.more_regions.iter();
        std::iter::once((self.region.as_str(), self.selectable))
            .chain(more.map(|r| (r.region.as_str(), r.selectable)))
    }

    /// The quota the stage read in each Region of the row.
    pub fn quotas(&self) -> impl Iterator<Item = &ModelQuota> {
        let more = self.more_regions.iter().map(|r| &r.tpm_quota);
        std::iter::once(&self.tpm_quota).chain(more).flatten()
    }

    /// The quota the stage read in `region` (`None`: the first Region of the row).
    pub fn quota_in(&self, region: Option<&str>) -> Option<&ModelQuota> {
        let region = region.unwrap_or(&self.region);
        self.quotas().find(|q| q.region == region)
    }

    /// The quota of the first Region when the row cannot run on the stage: it is 0, and so is that of every other Region a run can choose.
    pub fn zero_everywhere(&self) -> Option<&ModelQuota> {
        let zero = |q: &&ModelQuota| q.state == QuotaState::Zero;
        let mut others = self.more_regions.iter().filter(|r| r.selectable);
        let none_left = others.all(|r| r.tpm_quota.as_ref().filter(zero).is_some());
        self.tpm_quota.as_ref().filter(zero).filter(|_| none_left)
    }

    /// Each Region of the row with the place of its quota.
    pub fn quota_places(&mut self) -> impl Iterator<Item = (&str, &mut Option<ModelQuota>)> {
        let more = self.more_regions.iter_mut();
        std::iter::once((self.region.as_str(), &mut self.tpm_quota))
            .chain(more.map(|r| (r.region.as_str(), &mut r.tpm_quota)))
    }
}

/// Issue 1212 (protocol 1.82.0): the tokens-per-minute quota of one model route in the stage's own account, read at the time of the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuota {
    /// The Service Quotas code of the quota (`L-` and 8 characters 0-9 and A-F), from the row's `tpmQuotaCode` in `engine/catalog/models.json`.
    pub code: String,
    /// The AWS account the stage read the quota in: the stage's own.
    pub account: String,
    /// The Region of the read: the one of the row, or of its `moreRegions`, that holds this quota.
    pub region: String,
    pub state: QuotaState,
    /// The value Service Quotas answered, in tokens per minute, as a whole number; present when the quota was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// Why the quota was not read (a refused read, a throttle, no answer in time, no value applied in the account); present for `unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Protocol 1.85.0 (issue 1283): the use the stage measured of the quota, with its source ([`crate::limits::MeasuredUse`]). Left out when
    /// the stage did not measure it, so a quota without it is byte for byte one of 1.84.0.
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub used: Option<crate::limits::MeasuredUse>,
}

/// Issue 1212: what the stage knows of a quota.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum QuotaState {
    /// The quota is 0 in the stage's account: every call of the model there is throttled, and a run on it is refused.
    Zero,
    /// The quota is above 0.
    Available,
    /// The stage could not read the quota; a run on the model is not refused for it.
    Unread,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartRunResponse {
    pub run_id: String,
    pub status: GoalStatus,
    /// Protocol 1.74.0 (issue 1146): the one file of the request's `uploads` that the stage still waits for, with a presigned PUT; the answer is
    /// then `202` and the run has not started. The client PUTs the file and sends the same start again with the same Idempotency-Key. Absent when
    /// every file is there (the answer is `201` and the run started), and in every answer to a request without `uploads`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<crate::direct::UploadTarget>,
    /// Protocol 1.77.0: `true` when a deploy held the stage and the stage put the run in its queue in place of the 409 of a stage
    /// that is being updated: the run waits and the stage starts it itself after the update, in the order the stage queued it. Only a start
    /// that asked for it with the query word [`crate::direct::DURING_UPDATE_QUERY`] gets it; left out otherwise, so every other answer is
    /// byte for byte an answer from before 1.77.0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_update: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub status: GoalStatus,
    pub phase: GoalPhase,
    pub target: RunTarget,
    pub created_at: String,
    pub owner_principal_arn: String,
    /// Why a cleared run ended when its `run` execution ended ABORTED, FAILED or TIMED_OUT before
    /// the run finished.
    // Boxed (wire-identical) so every summary, and the `ham` TUI message that carries one, grows by
    // a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted: Option<Box<crate::orchestration::RunAbortedPayload>>,
    /// The Run item's kind: `probe` for a run `hamh-dispatch` wrote, absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RunKind>,
    /// Protocol 1.37.0: set on an `active` direct run whose Cline is waiting for the user (the open blocking question), so the run list can
    /// show it. control-api fills it from a tail read of the direct agent's events; a failed read leaves it absent.
    // Boxed (wire-identical) like `aborted`, so every summary, and the `ham` TUI message that carries one, grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_input: Option<Box<NeedsInputBrief>>,
    /// Protocol 1.93.0 (issue 1375): set on an `active` direct run whose last question has an answer and is not closed: where that answer is.
    /// Such a run carries no `needsInput`. control-api fills it from the read that fills `needsInput`; absent from a service that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_input: Option<Box<AnsweredInputBrief>>,
    /// Protocol 1.38.0: the id of the run this follow-up run continues from (`ham continue`), the run whose delivered head it started
    /// on. Absent for an ordinary run and for every run that was stored before the member existed. It is the id alone: the request's
    /// `continueFrom` object (with the head control-api resolved) stays in the stored start request. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_from: Option<String>,
    /// Protocol 1.90.0 (issue 1396): the controller role (a role ARN the stage names in `CONTROLLER_PRINCIPALS`) that started this run from
    /// another owner's run (a follow-up, a resume or a retry), as the Run item stores it. Such a run is that owner's (`ownerPrincipalArn`).
    /// Absent for a run its owner started and from a service that predates the member, so the summary of such a run is the one every
    /// earlier client read. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_principal_arn: Option<String>,
    /// Why a `paused` or `stalled` run stopped, as the Run item stores it (`code: sentence`). Protocol 1.73.0 (issue 1107): also why
    /// a `blocked` run is blocked, with the code `blocked` and as its sentence the first 1,000 characters of the reason of the run's
    /// `goal.blocked` event. Absent for every other status, for a held run that never started (its `startWhen` says what it waited
    /// for), and for a run that a service before 1.73.0 blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
    /// How a `paused` or `stalled` run can go on. Protocol 1.73.0 (issue 1107): a `blocked` run that carries `statusReason` carries
    /// `none`, because the service resumes no blocked run. Absent for every other run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_mode: Option<crate::goal::ResumeMode>,
    /// The number of the run's last session (slice); 1 for a run that never renewed its session. Absent for a run written before the
    /// member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<u32>,
    /// Protocol 1.63.0: when the user's keep-the-work cancel of this run was recorded (the Run item's `cancelRequestedAt`). Set only
    /// while the run is `active`: the run then starts no further session and ends when its session has answered or is called lost. Absent
    /// for every other run and from a service that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    /// Issue 1420 (protocol 1.90.0, the callback pause): the pause the run waits in before a new session, from the Run item's
    /// `pauseWait`, set only while the run is `active` and no cancel is recorded. The start of a session did not run (the account's EC2
    /// capacity or vCPU limit, a throttle) and the service waits before it starts the next one. Absent for every other run and from a
    /// service that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<RunPause>,
    /// Protocol 1.63.0: the time of the last heartbeat the service received from the run's session, set only when the service itself
    /// finds the session silent: the run is `active`, is not delivering and does not wait for the user's answer, its session is not ended,
    /// and that heartbeat is at least 150 seconds old by the service's clock. A session that has sent no heartbeat yet is never called
    /// silent. Absent otherwise and from a service that predates the member. The client compares nothing with its own clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_silent_since: Option<String>,
    /// Protocol 1.90.0 (issue 1350): the newest event the run's session recorded, as the service read it, and its age in whole seconds by the
    /// service's clock (a time in the future reads 0). Set only while the run is `active`, is no probe, is not delivering and does not wait
    /// for the user's answer, and only when the service's read found an event of the session; set also beside `sessionSilentSince`, a separate
    /// observation. A session records nothing while one long command runs, so an old event is no loss. A member that does not parse (or whose
    /// `eventId` is no ULID) reads as absent. Absent otherwise and from a service that predates the member. `RunDetail` carries it in its
    /// `summary`.
    // Boxed (wire-identical) like `startWhen`, so every summary grows by a pointer.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_progress"
    )]
    pub progress: Option<Box<RunProgress>>,
    /// Protocol 1.65.0: the engine the run is on, as the Run item stores it (`engine`). Left out for a run on the default engine, so
    /// the summary of such a run is the one every earlier client read. Absent therefore means the default engine: a run on it, a run that
    /// was stored before the Run item named an engine, or the answer of a service that predates the member. `RunDetail` carries it in its
    /// `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<crate::common::Engine>,
    /// Protocol 1.71.0 (issue 1145): the start condition of a held run that has not started: while it waits (the run is `active`), and
    /// after it ended without starting (`blocked`, or `cleared` by a cancel), because only the stage's launch of the run takes the condition
    /// off. Absent for every other run and from a service that predates the member. `RunDetail` carries it in its `summary`.
    // Boxed (wire-identical) like `aborted`, so every summary, and the `ham` TUI message that carries one, grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_when: Option<Box<StartWhen>>,
    /// Protocol 1.75.0 (issue 1114): the branch the run started from, as its start request named it (`baseRef`) and the Run item stores it. Absent
    /// for a run whose request named none (it started from the repository's default branch, or from the head an earlier run delivered) and from a
    /// service that predates the member, so the summary of such a run is the one every earlier client read. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Protocol 1.89.0 (issue 1365): the commit the run's start request required the tip of `baseRef` to be (`requiredBaseSha`), as the Run
    /// item stores it. The commit the run really started from is `baseSha` of the run list (`ham runs --json`). Absent for a run whose request
    /// named none and from a service that predates the member, so the summary of such a run is the one every earlier client read. `RunDetail`
    /// carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_base_sha: Option<String>,
    /// Protocol 1.90.0 (issue 1399): the inputs the run's start request named that a follow-up keeps (its `readRepos`, the names of its
    /// attached files and its compute choice), as the Run item stores them; `ham continue` carries them into the new run. An empty object
    /// for a run started without any. Absent for a run stored before the member existed and from a service that predates it, so the summary
    /// of such a run is the one every earlier client read. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_inputs: Option<crate::start_inputs::StartInputs>,
    /// Protocol 1.76.0 (issue 1157): how many files the run's start request listed in `uploads` (the files `ham` put into the run's own
    /// input before it started), as the Run item stores it. A retry or a resume of such a run is refused (`uploads-not-carried`), so a
    /// client can leave it before it asks. Absent for a run without uploads, for a run stored before the member existed and from a service
    /// that predates it, so the summary of such a run is the one every earlier client read. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploads: Option<u32>,
    /// Protocol 1.77.0: when the run began to wait for the stage's update (the Run item's `updateWait.since`): a start the stage
    /// queued while a deploy held it, or a held run whose own condition came true then. Like `startWhen`, it is set while the run is held
    /// and after it ended without starting; the Run item keeps the record when the run has started. Absent for every other run and from a
    /// service that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_wait_since: Option<String>,
    /// Protocol 1.82.0 (issue 1245): the session of a coordinator's watch the run joined at its start (the Run item's `watchSession`).
    /// Absent for a run without a session and from a service that predates the member, so the summary of such a run is the one every
    /// earlier client read. `RunDetail` carries it in its `summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_session: Option<String>,
    /// Protocol 1.82.0 (issue 1245): the transition ids a reader of the session acknowledged for this run (`POST
    /// /v1/runs/{runId}/watch/ack`), in the order recorded. Empty is left out. The read of one run (`GET /v1/runs/{runId}`) reads the Run
    /// item consistently; the list reads an index that can be a moment behind it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_acks: Vec<String>,
    /// Protocol 1.84.0: the tags the person gave the run in its start request (`tags`), as they gave them. The summary carried no tag of the
    /// person before (the run list's row adds the effective tags of the run's search item as `tags`), so the member has its own name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_tags: Vec<String>,
    /// Protocol 1.84.0: the schedule the run belongs to, as its start request named it; the stage serves schedules (row R43) and every run
    /// of a series carries it. Absent for every other run and from a stage that predates the member or serves no schedules yet. `RunDetail`
    /// carries it in its `summary`.
    // Boxed (wire-identical) like `startWhen`, so every summary, and the `ham` TUI message that carries one, grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Box<Schedule>>,
    /// Protocol 1.84.0: the id of the run that started the schedule this run is a start of; absent for that first run and for every run
    /// without a schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_from: Option<String>,
    /// Protocol 1.84.0: the ticket the run is for, as its start request named it (or the run it continues named it). The stage serves ticket
    /// keys: the run's read and its list row carry it. Absent for a run without a ticket and from a stage that predates the member.
    // Boxed (wire-identical), as `schedule`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<Box<ExternalRef>>,
    /// Protocol 1.90.0 (issue 1335): the tokens of the run so far, the sum over its Turn items of the usage each reported at its end, else
    /// the newest live figure a heartbeat of its session reported (`TurnItem::counted_usage`). Set on an `active` row of the run list that
    /// is no probe and in the summary of an active run's detail. Absent on every other row, when no Turn item has a figure, when the read
    /// failed or did not finish, and from a service that predates the member.
    // Boxed (wire-identical), as `needsInput` and `startWhen`, so every summary, and the `ham` TUI message that carries one, grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Box<Usage>>,
    /// Protocol 1.90.0 (issue 1413): why the repository part of a delivered run failed, as the Run item stores it: the step (`push` or
    /// `pull-request`), the reason and, for `pull-request`, the branch that was pushed. The run stays `complete` with its zip. Absent for a run
    /// whose pull request opened, for a run without a pull request by design and from a stage that predates the member. `RunDetail` carries
    /// it in its `summary`.
    // Boxed (wire-identical) like `schedule`, so every summary grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_problem: Option<Box<crate::delivery_problem::DeliveryProblem>>,
}

/// Protocol 1.90.0 (issue 1350): the newest event of a run's session and its age, the member `progress` of [`RunSummary`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunProgress {
    /// The ULID of the event.
    pub event_id: String,
    /// Its age in whole seconds by the service's clock when it answered; 0 for a time in the future.
    pub age_s: u64,
}

/// `deserialize_with` for [`RunSummary::progress`]: a value that is no object, does not parse as [`RunProgress`], or whose `eventId` is no
/// ULID, reads as `None`, so a malformed member never fails the whole summary.
pub fn lenient_progress<'de, D>(d: D) -> Result<Option<Box<RunProgress>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    // Only an object: serde would also read a struct from a list of its fields.
    if !v.is_object() {
        return Ok(None);
    }
    Ok(serde_json::from_value::<RunProgress>(v)
        .ok()
        .filter(|p| crate::common::is_ulid(&p.event_id))
        .map(Box::new))
}

/// The one-line form of an open question in the run list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NeedsInputBrief {
    pub request_id: String,
    pub reason: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// The one-line form of an answered question in the run list (protocol 1.93.0, issue 1375). Never the answer's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnsweredInputBrief {
    pub request_id: String,
    /// Which kind of answer it is: `continue_with_prompt`, `new_session_with_prompt`, `try_model` or `finish`.
    pub action: String,
    /// When the service accepted it (RFC 3339 UTC).
    pub accepted_at: String,
    /// `waiting` until a session takes it, `taken` once one did, or `answered` for a question of a worker that does not report the taking.
    pub state: String,
}

/// `POST /v1/runs/{runId}/input`: the user's answer to a question of a direct run (owner only). The request id is
/// the nonce: the same answer again is idempotent, another answer to the same request is 409 `already-answered`. Rules by action:
/// `continue_with_prompt` needs `text`; `new_session_with_prompt` takes `text` optionally; `try_model` needs `model` and takes `text`
/// optionally; `finish` takes neither. The origin is not a member: control-api writes `user`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputAnswer {
    /// The `requestId` of the open `needs-input` event (a ULID).
    pub request_id: String,
    pub action: crate::direct_input::InstructAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `try_model` only: a route id from the question's `models`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The reply to [`InputAnswer`]: 202 `queued` or `re-queued`, 200 `already-queued`. Queued means the answer is in the run's control queue,
/// not that a session has taken it: the worker's event with `answerTaken` says so, and `input-received` what the session does with it. An answer
/// the service knows no session can take is refused with 409 `run-finished` or `no-live-session`, and one to a question that is closed with 410
/// `request-expired` (issue 1375).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputAccepted {
    pub run_id: String,
    pub request_id: String,
    /// `queued`, `already-queued` or `re-queued`.
    pub state: String,
}

/// Issue 1420 (protocol 1.90.0): the pause a run waits in before a new session, as the run's summary carries it ([`RunSummary::pause`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunPause {
    /// The session the run starts after the pause.
    pub session: u32,
    /// When the pause ends at the latest (RFC 3339 UTC).
    pub ends_at: String,
}

impl RunSummary {
    /// A run a probe wrote through `hamh-dispatch`: not one the user started.
    pub fn is_probe(&self) -> bool {
        self.kind == Some(RunKind::Probe)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListRunsResponse {
    pub runs: Vec<RunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
}

/// Links come only from harness-authored delivery events (invariant 4).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunLinks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip_artifact_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
    pub summary: RunSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetLimit>,
    pub tokens_used: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub links: RunLinks,
    /// `costUsd` by model and engine; absent until a turn of the run reports usage.
    // Boxed (wire-identical) so the detail, and the `ham` TUI message that carries one, stays within the size the lint allows beside the
    // summary's members (issue 1245).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Box<RunCost>>,
    /// Protocol 1.90.0: the people's decisions on the run's risk report, newest first; left out when the read succeeded and found
    /// none, so such a detail is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_decisions: Option<crate::risk_decision::RiskDecisionHistory>,
}

/// A run's token cost by model and engine: the engine-reported usage of its turns
/// priced with control-api's pinned price table. The authoritative check is the Bedrock invocation
/// log keyed `<run>.<agent>`: `ham-cost-reconcile` requires the two to agree within 2%.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunCost {
    /// The pinned price table's version.
    pub prices_version: String,
    /// One line per model and engine, in model order.
    pub lines: Vec<CostLine>,
    /// Turns that ended without engine-reported usage: their tokens are in no line.
    pub turns_without_usage: u32,
    /// Models with usage but no row in the price table: their tokens count and price at zero.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_models: Vec<String>,
    /// The tokens of the prompts that answered, as the workers of the run's sessions declared them
    /// (`TranscriptSummary.answeredTokens`), added up over exactly the turns whose usage is in `lines`. The tokens of `lines`
    /// minus this number are what the engine used outside the prompts that answered. Absent when one of those turns declared no
    /// number (a worker that predates the member, a session that left no summary) and when the sum passes the largest number:
    /// the service then gives no number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostLine {
    pub model_id: String,
    pub engine: Engine,
    pub usage: Usage,
    pub usd: f64,
    /// Protocol 1.84.0 (issue 21): the price tier the line was priced at, when the price table gives the model more than one. The stage serves
    /// it for a tiered model (the words are at [`PriceTier::kind`]). Absent: the one price of the model, and every line of a stage that
    /// predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<PriceTier>,
    /// Protocol 1.95.0: the least the line can cost, when `usd`, the most, is not exact: some of its requests are known only
    /// as one total above the threshold. Absent: `usd` is exact, or the stage predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_usd: Option<f64>,
    /// Protocol 1.84.0: the part of `usd` the prompt-cache writes cost. The stage serves it on every priced line. Absent when the
    /// stage did not split it out: a model without a price row, and a stage that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_usd: Option<f64>,
    /// Protocol 1.84.0: the part of `usd` the prompt-cache reads cost. The stage serves it on every priced line. Absent when the
    /// stage did not split it out: a model without a price row, and a stage that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_usd: Option<f64>,
}

/// Protocol 1.84.0 (issue 21): the price tier of a cost line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PriceTier {
    /// `standard`: every request was at or below the threshold. `per-call` (protocol 1.95.0): some were above it, each priced at its own size.
    /// `long-context`: some are known only as one total above it, so the line is a range.
    pub kind: String,
    /// The input tokens of one prompt above which the tier's price applies; absent for a tier without a threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_tokens: Option<u64>,
}

/// `GET /v1/costs` (protocol 1.84.0, issue 21): the caller's cost totals, by run, by model and by UTC day, priced with one price table.
/// The query takes `since` and `until` (UTC days, `YYYY-MM-DD`). The stage serves the route (issue 21, the cost totals); a stage of 1.84.0
/// from before that answers 422 `costs-not-served`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostsResponse {
    /// The version of the price table every row was priced with ([`RunCost::prices_version`]).
    pub prices_version: String,
    /// One row per run: `key` is the run id.
    #[serde(default)]
    pub by_run: Vec<CostTotal>,
    /// One row per model: `key` is the model id.
    #[serde(default)]
    pub by_model: Vec<CostTotal>,
    /// One row per UTC day: `key` is the day, `YYYY-MM-DD`.
    #[serde(default)]
    pub by_day: Vec<CostTotal>,
    /// Runs were left out (a page limit, a run whose cost could not be read): the totals are lower bounds. Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// One row of [`CostsResponse`]: tokens by kind (`usage`) and the US dollars they cost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostTotal {
    pub key: String,
    pub usage: Usage,
    pub usd: f64,
    /// The part of `usd` the prompt-cache writes cost, when the stage split it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_usd: Option<f64>,
    /// The part of `usd` the prompt-cache reads cost, when the stage split it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_usd: Option<f64>,
    /// Protocol 1.90.0 (issue 1335): the row holds a run that is still working: its status is `active` and one of its Turn items counts a
    /// live figure (`TurnItem::live_open`), so its tokens and dollars rise until its session ends. Left out when false, so an answer with no
    /// such run is the answer of 1.89.0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}

/// Response to pause, resume and cancel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunControlResponse {
    pub run_id: String,
    pub status: GoalStatus,
    /// Protocol 1.63.0: what the service recorded for a cancel that keeps the work, on a run that is `active` and has a session record.
    /// Absent for every other answer (a run that was cleared, a discard) and from a service that predates the member: the client then prints
    /// the status alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel: Option<CancelRecorded>,
}

/// A cancel that the service recorded: the member `cancel` of the answer of `POST /v1/runs/{runId}/cancel` and, with a
/// `kind`, the payload of the harness's `run.waiting` event of kind [`crate::direct_input::CANCEL_RECORDED_KIND`]. The record stands whatever
/// the run's session does: the run starts no further session and delivers what exists. Three forms, by what the service knew when the cancel
/// arrived: a session that answers (`sessionLive`), a run that is already delivering (`delivering`), and neither (no session that answers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CancelRecorded {
    /// When the cancel was recorded (RFC 3339 UTC): the time of the first cancel of the run; a repeated cancel answers the same time.
    pub requested_at: String,
    /// The number of the run's session when the cancel arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<u32>,
    /// The run has a session that the service has not ended and that is asked to stop. It says nothing about whether that session answers.
    #[serde(default)]
    pub session_live: bool,
    /// The run is already delivering what exists: its session has ended and nothing will be called lost. Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delivering: bool,
    /// The last heartbeat the service received from the session, when it holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<String>,
    /// For a session that is asked to stop (`sessionLive`): the latest time at which the service calls the session lost when it stays silent
    /// (the later of its last heartbeat and its start, plus [`crate::direct::SESSION_LOST_AFTER_S`] seconds). It is no promise of when the
    /// run ends. Absent in the other two forms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_after: Option<String>,
    /// Protocol 1.90.0 (issue 1396): the controller role (a role ARN the stage names in `CONTROLLER_PRINCIPALS`) whose cancel of another
    /// owner's run was recorded. Absent for the run owner's cancel and from a service that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_principal_arn: Option<String>,
}

/// `GET .../events?shard=&after=`: one shard, events after the cursor in ULID order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    pub events: Vec<Envelope>,
    /// Cursor for the next read; the last `eventId` returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactView {
    pub artifact_id: String,
    pub kind: ArtifactKind,
    pub s3_uri: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListArtifactsResponse {
    pub artifacts: Vec<ArtifactView>,
}

/// One repository allowlist entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepoAllowView {
    pub target: crate::target::RepoTarget,
    pub added_by: String,
    pub added_at: String,
}

/// `GET /v1/repos`: the allowlist `ham doctor` prints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListReposResponse {
    pub repos: Vec<RepoAllowView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RepoAdminAction {
    Allow,
    Deny,
}

/// `POST /v1/admin/repos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoAdminRequest {
    pub action: RepoAdminAction,
    pub target: crate::target::RepoTarget,
}

// A request that still carries the retired member `audrecRecordId` (an older `ham-admin` sends it) is accepted and the member is ignored: it is
// neither checked nor kept, and it is not part of the contract. Any other unknown member is refused.
impl<'de> Deserialize<'de> for RepoAdminRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The members the contract has, and the retired one that is read and dropped.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Members {
            action: RepoAdminAction,
            target: crate::target::RepoTarget,
            #[serde(default)]
            #[allow(dead_code)]
            audrec_record_id: Option<serde::de::IgnoredAny>,
        }
        let m = Members::deserialize(deserializer)?;
        Ok(Self {
            action: m.action,
            target: m.target,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepoAdminResponse {
    pub action: RepoAdminAction,
    pub target: crate::target::RepoTarget,
    /// The entry after an `allow`; absent after a `deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<RepoAllowView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadUrlResponse {
    pub url: String,
    /// The presigned URL's true expiry.
    pub expires_at: String,
    /// Protocol 1.90.0 (issue 54): when the credentials the URL was signed with expire, RFC 3339 UTC; the URL stops working then, and
    /// `expiresAt` is never later. Left out when the signing credentials report no expiry (the Lambda environment's own, a stage without
    /// the signer role, or one of protocol 1.89.0), so such an answer is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_expires_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelsResponse {
    pub rows: Vec<CatalogRow>,
    pub excluded: Vec<ExcludedModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmIResponse {
    pub principal_arn: String,
    pub account: String,
}

/// The body of `POST /v1/prompt-help`: the prompt as it stands in the New run form of the terminal app. A member
/// the service does not know is refused. The service stores nothing of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptHelpRequest {
    pub prompt: String,
}

/// The answer of `POST /v1/prompt-help`: a clearer wording of the prompt from the helper model, or none, and a state word. The
/// text becomes a prompt only when a person reads it and chooses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptHelpResponse {
    /// The suggested wording. `null` when the helper has nothing to add, when prompt help is not served on the stage, and after a failure.
    #[serde(default)]
    pub suggestion: Option<String>,
    /// `ok`, `off` or `failed`. A reader treats a word it does not know as `failed`.
    pub state: String,
}

impl PromptHelpResponse {
    /// The helper answered: a suggestion, or `null` when it has nothing to add.
    pub const OK: &'static str = "ok";
    /// Prompt help is not served on the stage. A client does not ask that backend again until it starts anew.
    pub const OFF: &'static str = "off";
    /// The helper did not answer in time, or its answer was refused.
    pub const FAILED: &'static str = "failed";
}

/// Protocol 1.82.0 (issue 1201): the rule of the stage that one reason of a start check names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StartCheckRule {
    /// The stage's repository-name rule does not cover the `cc:` name; the stage owner changes the rule.
    RepoNames,
    /// A `--new-repo` name outside the two forms the harness makes; the person names the repository again.
    NewRepoName,
    /// The `cc:` repository has no allowlist entry on the stage; an operator adds it.
    Allowlist,
    /// The allowlist entry under the target's key names another target.
    AllowlistTarget,
    /// A GitHub or GitLab target, which the stage does not serve.
    Scheme,
    /// Protocol 1.90.0 (issue 1336): the `cc:` target's `baseRef` does not exist in the repository and no `--after` run creates it; the
    /// person names an existing branch or the run that makes it. Only a client that sends the query word [`CHECK_BASE_QUERY`] gets it.
    BaseRef,
}

/// Protocol 1.90.0 (issue 1336): the query word of `POST /v1/direct/runs/check` with which a client says it reads the rule
/// [`StartCheckRule::BaseRef`] (`baseRef=1`, [`CHECK_BASE_QUERY_VALUE`]). The rule has no catch-all value, so an older `ham` cannot read
/// it: a check without the word that would get a `base-ref` reason is answered 409 [`CHECK_BASE_NEEDS_UPDATE_CODE`] with
/// [`CHECK_BASE_NEEDS_UPDATE`], and nothing is written.
pub const CHECK_BASE_QUERY: &str = "baseRef";
/// The one value of [`CHECK_BASE_QUERY`].
pub const CHECK_BASE_QUERY_VALUE: &str = "1";
/// The code of that 409; it ends in `ham_core::update::NEEDS_UPDATE_SUFFIX`.
pub const CHECK_BASE_NEEDS_UPDATE_CODE: &str = "base-ref-needs-update";
/// The sentence of that 409.
pub const CHECK_BASE_NEEDS_UPDATE: &str = "the base branch of this check does not exist and only a newer ham can read that answer; run ham update and check again";

/// One reason a start would be refused for (issue 1201): the rule and the sentence the start or the repo-gateway gives, which names who acts and how.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartCheckReason {
    pub rule: StartCheckRule,
    pub message: String,
}

/// What a `--repo` start of the same name would get (issue 1201): whether it is admissible and its reasons, in the start's order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartCheckAsRepo {
    pub admissible: bool,
    pub reasons: Vec<StartCheckReason>,
}

/// Protocol 1.82.0 (issue 1201): the answer of `POST /v1/direct/runs/check`, which takes the body of a start and starts nothing. `admissible`
/// is `true` when `reasons` is empty. `reasons` holds every reason a start of the same body would be refused for, in the order the start
/// checks them; the start itself refuses with the first. The stage asks again at every real start, so an answer holds only until the stage's
/// policy changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartCheckResponse {
    /// The target of the request.
    pub target: RunTarget,
    pub admissible: bool,
    pub reasons: Vec<StartCheckReason>,
    /// For a `--new-repo` name refused for its form alone: what `--repo` of the same name would get, because an existing repository needs
    /// other actions than a new name. Left out for every other answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_repo: Option<StartCheckAsRepo>,
}
