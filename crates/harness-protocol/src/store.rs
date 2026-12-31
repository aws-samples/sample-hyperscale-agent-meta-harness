//! DynamoDB items, key builders and the S3 layout.
//!
//! One table `harness`. Items carry their natural ids; [`Keyed::key`] derives the `PK` and `SK`
//! attributes, so a writer adds them from the item and a key can never disagree with its item.
//! Every mutable item carries `version` for optimistic locking.

use crate::api::internal::PendingControl;
use crate::common::{BudgetLimit, Engine, ModelUsage, Transport, Usage};
use crate::envelope::{Authority, Envelope};
use crate::goal::{GoalPhase, GoalStatus, VerdictRef};
use crate::messages::{MessageCtlItem, MessageItem, OwnerRateItem};
use crate::target::{RepoTarget, RunTarget};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Event partitions per run; harness-authored events use shard 0.
pub const EVENT_SHARDS: u8 = 32;

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Event shard: 0 for harness events, FNV-1a 64 of the agent id mod 32 for agent events.
pub fn event_shard(authority: Authority, agent_id: Option<&str>) -> u8 {
    match (authority, agent_id) {
        (Authority::Agent, Some(id)) => (fnv1a64(id.as_bytes()) % u64::from(EVENT_SHARDS)) as u8,
        _ => 0,
    }
}

/// Partition and sort key builders.
pub mod keys {
    use crate::common::{Engine, Protocol};
    use crate::target::RepoTarget;

    pub const META: &str = "META";
    pub const PR: &str = "PR";
    /// The allowlist's listing item (`ham doctor`); no target key can equal it (`cc:` and `gl:`
    /// keys carry a scheme, `gh:` keys a slash).
    pub const REPO_ALLOW_INDEX_PK: &str = "REPOALLOW#INDEX";
    /// The stage's queue of starts that wait for an update: one item (with [`META`]) whose `tail` is the run queued last.
    pub const UPDATE_QUEUE_PK: &str = "QUEUE#stage-update";

    pub fn run_pk(run_id: &str) -> String {
        format!("RUN#{run_id}")
    }
    /// `GOAL#root` for the run goal, `GOAL#<taskId>` for a sub-goal.
    pub fn goal_sk(task_id: Option<&str>) -> String {
        format!("GOAL#{}", task_id.unwrap_or("root"))
    }
    pub fn agent_sk(agent_id: &str) -> String {
        format!("AGENT#{agent_id}")
    }
    /// Zero-padded so turns sort numerically (n below 1,000,000).
    pub fn turn_sk(agent_id: &str, n: u32) -> String {
        format!("TURN#{agent_id}#{n:06}")
    }
    /// Every control queued for one agent: `begins_with(SK, control_prefix(agent))`.
    pub fn control_prefix(agent_id: &str) -> String {
        format!("CTRL#{agent_id}#")
    }
    /// A message of the user (protocol 1.38.0): `MSG#<messageId>`; the ULID sorts the messages of a run by when the client minted them.
    pub fn message_sk(message_id: &str) -> String {
        format!("{MESSAGE_PREFIX}{message_id}")
    }
    /// Every message of a run: `begins_with(SK, MESSAGE_PREFIX)`. It does not match [`MESSAGE_CTL`].
    pub const MESSAGE_PREFIX: &str = "MSG#";
    /// The one item every message transition of a run goes through.
    pub const MESSAGE_CTL: &str = "MSGCTL";
    /// The per-owner admission counters of the message limit: `MSGRATE#<principalArn>`.
    pub fn owner_rate_pk(principal_arn: &str) -> String {
        format!("MSGRATE#{principal_arn}")
    }
    /// One clock minute, zero padded so the counters of an owner sort by time.
    pub fn owner_rate_sk(minute: u64) -> String {
        format!("{minute:012}")
    }
    /// `control_id` is a ULID, so an agent's controls sort by creation.
    pub fn control_sk(agent_id: &str, control_id: &str) -> String {
        format!("{}{control_id}", control_prefix(agent_id))
    }
    pub fn event_pk(run_id: &str, shard: u8) -> String {
        format!("EVT#{run_id}#{shard:02}")
    }
    /// Issue 309: the sort key of an event shard's head item, beside the events in `EVT#<run>#<shard>`. Its raw attributes are `SEQ` (the
    /// last sequence number given), `LAST` (the largest stored event id) and, once, `BASE` (the newest event id stored before the head
    /// existed). `#` sorts before every ULID character, so no read `SK > :after` or `SK >= EVENT_SK_FLOOR` returns it.
    pub const EVENT_HEAD_SK: &str = "#HEAD";
    /// Issue 309: the prefix of a re-mint pointer's sort key ([`event_mint_sk`]).
    pub const EVENT_MINT_PREFIX: &str = "#MINT#";
    /// Issue 309: the sort key of the pointer of an event the append point re-minted: `#MINT#<the id the writer gave>`, whose raw attribute
    /// `ID` is the id stored. A retry that offers the first id finds it and is a duplicate.
    pub fn event_mint_sk(offered_id: &str) -> String {
        format!("{EVENT_MINT_PREFIX}{offered_id}")
    }
    /// Issue 309: the lower key bound of every event-partition read without a cursor (`SK >= "0"`): every event id (a ULID) sorts at or
    /// above it and the head and the pointers below it, so they never count against a page limit.
    pub const EVENT_SK_FLOOR: &str = "0";
    pub fn artifact_sk(artifact_id: &str) -> String {
        format!("ART#{artifact_id}")
    }
    pub fn catalog_sk(
        profile_id: &str,
        protocol: Protocol,
        region: &str,
        engine: Engine,
    ) -> String {
        format!(
            "{profile_id}#{}#{region}#{}",
            protocol.as_str(),
            engine.as_str()
        )
    }
    pub fn repo_allow_pk(target: &RepoTarget) -> String {
        target.allowlist_key()
    }
    /// Every risk decision of a run in the order the service stored them: `begins_with(SK, RISK_DECISION_PREFIX)`.
    /// No other item of the `RUN#` partition starts with it (META, GOAL#, AGENT#, TURN#, CTRL#, MSG#, MSGCTL, DECISIONS#, ART#), and it does not
    /// match [`RISK_DECISION_ID_PREFIX`].
    pub const RISK_DECISION_PREFIX: &str = "RISKDEC#";
    /// The pointer of one risk decision by its id: `RISKID#<decisionId>`, written with the history row in one transaction.
    pub const RISK_DECISION_ID_PREFIX: &str = "RISKID#";
    /// The history row of one risk decision: `RISKDEC#<decidedAt>#<decisionId>`. `decided_at` is fixed width UTC to the millisecond
    /// (`YYYY-MM-DDTHH:MM:SS.mmmZ`), so the rows of a run sort by the service's clock, and the ULID keeps two at the same millisecond apart.
    pub fn risk_decision_sk(decided_at: &str, decision_id: &str) -> String {
        format!("{RISK_DECISION_PREFIX}{decided_at}#{decision_id}")
    }
    /// The pointer row of one risk decision: `RISKID#<decisionId>`.
    pub fn risk_decision_id_sk(decision_id: &str) -> String {
        format!("{RISK_DECISION_ID_PREFIX}{decision_id}")
    }
    /// An IAM ARN never contains `#`, so the caller part is unambiguous.
    pub fn idempotency_pk(principal_arn: &str, idempotency_key: &str) -> String {
        format!("IDEM#{principal_arn}#{idempotency_key}")
    }
}

/// S3 object layout under the artifacts bucket.
pub mod s3 {
    pub fn input_prefix(run_id: &str) -> String {
        format!("runs/{run_id}/input/")
    }
    pub fn repo_bundle_key(run_id: &str) -> String {
        format!("{}repo.bundle", input_prefix(run_id))
    }
    /// The staged copy of a repository the run reads (protocol 1.71.0, `readRepos`): `runs/<run>/input/read/<name>.bundle`, written by the
    /// repo-gateway only and read by the run's own worker sessions. `name` is a CodeCommit name that passed
    /// [`crate::direct::check_read_repos`].
    pub fn read_bundle_key(run_id: &str, name: &str) -> String {
        format!("{}read/{name}.bundle", input_prefix(run_id))
    }
    /// The bundle of the branch at place `i` of the request's `fetchBranches` (protocol 1.80.0, issue 1193): `runs/<run>/input/fetch/<i>.bundle`,
    /// written by the repo-gateway only and read by the run's own worker sessions. The place names the key because a branch name may hold `/`.
    pub fn fetch_bundle_key(run_id: &str, i: usize) -> String {
        format!("{}fetch/{i}.bundle", input_prefix(run_id))
    }
    /// The branches of the request's `fetchBranches` as one object (issue 1479): `runs/<run>/input/fetch-branches.json`, the body
    /// `{"fetchBranches":[...]}` in the request's order, written by run-session's `prepare` and read by the repo-gateway's stage step, so the
    /// names stay out of the run machine's state. The run id names the key; the gateway never takes a key from its payload.
    pub fn fetch_branches_key(run_id: &str) -> String {
        format!("{}fetch-branches.json", input_prefix(run_id))
    }
    /// The bundle of the branch a message brings into a running session (protocol 1.90.0, issue 1393): `runs/<run>/input/fetch/m-<messageId>.bundle`,
    /// written by the repo-gateway only and read by the run's own worker sessions. The message id names the key, so no counter is shared with
    /// the start's bundles.
    pub fn message_fetch_bundle_key(run_id: &str, message_id: &str) -> String {
        format!("{}fetch/m-{message_id}.bundle", input_prefix(run_id))
    }
    /// The prefix of the files a run's request lists in `uploads` (protocol 1.74.0, issue 1146): `runs/<run>/input/upload/`.
    pub fn upload_prefix(run_id: &str) -> String {
        format!("{}upload/", input_prefix(run_id))
    }
    /// One file of the request's `uploads`: `runs/<run>/input/upload/<name>`, written by `ham` through a PUT that control-api presigned, and read
    /// by the run's own worker sessions. `name` passed [`crate::direct::check_uploads`].
    pub fn upload_key(run_id: &str, name: &str) -> String {
        format!("{}{name}", upload_prefix(run_id))
    }
    /// The full `POST /v1/runs` body, which the `run` execution reads.
    pub fn request_key(run_id: &str) -> String {
        format!("{}request.json", input_prefix(run_id))
    }
    /// A full-history bundle of `refs/heads/harness/<runId>` at the delivered head.
    pub fn verified_bundle_key(run_id: &str) -> String {
        format!("runs/{run_id}/deliverable/verified.bundle")
    }
    pub fn turn_prefix(run_id: &str, agent_id: &str, n: u32) -> String {
        format!("runs/{run_id}/agents/{agent_id}/turns/{n}/")
    }
    /// The stop digest of a direct run, written at every stop (protocol 1.37.0): `runs/<run>/agents/direct/turns/1/stop-digest-<n>.json`.
    pub fn direct_stop_digest_key(run_id: &str, n: u32) -> String {
        format!("{}stop-digest-{n}.json", turn_prefix(run_id, "direct", 1))
    }
    /// The audit copy of a fresh session's digest (protocol 1.37.0): `runs/<run>/agents/direct/turns/1/fresh-session-<n>.md`.
    pub fn direct_fresh_session_key(run_id: &str, n: u32) -> String {
        format!("{}fresh-session-{n}.md", turn_prefix(run_id, "direct", 1))
    }
    pub fn evidence_prefix(run_id: &str) -> String {
        format!("runs/{run_id}/evidence/")
    }
    pub fn deliverable_key(run_id: &str, repo: &str, sha7: &str) -> String {
        format!("runs/{run_id}/deliverable/{repo}-{run_id}-{sha7}.zip")
    }
    /// A held run's zip.
    pub fn partial_deliverable_key(run_id: &str, repo: &str, sha7: &str) -> String {
        format!("runs/{run_id}/deliverable/{repo}-{run_id}-{sha7}-partial.zip")
    }
    /// EVIDENCE.md, `evidence/` and their manifest, without `src/` and the bundle.
    pub fn evidence_archive_key(run_id: &str, repo: &str, sha7: &str) -> String {
        format!("runs/{run_id}/deliverable/{repo}-{run_id}-{sha7}-evidence.zip")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub pk: String,
    pub sk: String,
}

pub trait Keyed {
    fn key(&self) -> Key;
}

fn key(pk: String, sk: impl Into<String>) -> Key {
    Key { pk, sk: sk.into() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Starting,
    Running,
    Idle,
    Stopped,
    Failed,
}

/// How a turn's session found its workspace,
/// as the dispatcher recorded it before the invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ResumePath {
    /// A new session: the worktree comes from the turn's base bundle.
    Fresh,
    /// The same microVM generation as the previous turn: nothing restarted.
    Same,
    /// A new microVM on the same session ID found session storage with `HEAD == baseSha` and a
    /// clean tree.
    Fast,
    /// A new microVM on the same session ID found no worktree, another head or a dirty tree, so
    /// the worktree is restored from the last committed bundle.
    Slow,
}

impl ResumePath {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResumePath::Fresh => "fresh",
            ResumePath::Same => "same",
            ResumePath::Fast => "fast",
            ResumePath::Slow => "slow",
        }
    }
}

/// Turn-end class from the classifier (harness-core).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnClass {
    /// The engine reported completion; the harness runs gates.
    Completed,
    /// No tool call and no change; the harness runs gates.
    Idle,
    /// The turn produced nothing (counts toward `emptyTurnStreak`).
    Empty,
    /// The engine or its tools failed to execute (counts toward `execFailureStreak`).
    ExecFailure,
    /// The worker called `flag_blocked`.
    FlagBlocked,
    Cancelled,
    /// Bedrock throttling or quota beyond the retry window.
    Throttled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    /// The deliverable zip of a complete run.
    Zip,
    /// The zip of a held run.
    Partial,
    /// One task's bundle (`ham pull --artifact bundle:<taskId>`).
    Bundle,
    /// The evidence tree without `src/` and the bundle.
    Evidence,
    /// One agent's goal log (`ham pull --artifact log:<agentId>`).
    Log,
}

/// `RUN#<runId>` / `META`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunItem {
    pub run_id: String,
    pub owner_principal_arn: String,
    pub prompt_sha256: String,
    pub target: RunTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Protocol 1.89.0 (issue 1365): the commit the start request required the tip of `base_ref` to be (`requiredBaseSha`), written by
    /// control-api when it creates the run. Absent for a run whose request named none and for every item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_base_sha: Option<String>,
    /// Protocol 1.90.0 (issue 1399): the inputs of the start request that a follow-up keeps (`readRepos`, the names of the attached files,
    /// `compute`), written by control-api when it creates the run, also when all are empty (`{}`), for the run's summary. Absent for every
    /// item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_inputs: Option<crate::start_inputs::StartInputs>,
    pub status: GoalStatus,
    pub phase: GoalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetLimit>,
    pub engine_policy_version: u32,
    pub created_at: String,
    /// The stage's `deployment-digest` SSM parameter when the run was created.
    /// Absent before the first deploy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_digest: Option<String>,
    /// The stage's `deployed-source-tree` SSM parameter when the run was created (drill evidence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_tree: Option<String>,
    /// The python worker runtime version the run's first dispatch found on the `live` endpoint
    /// (evidence; never a qualifier).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// The endpoint every call on the run's python sessions uses as the qualifier: `v<N>`, the
    /// endpoint deploy.sh keeps on `runtimeVersion`, so a repoint of `live` leaves an in-flight run
    /// on its version; `live` when that endpoint was missing at the first dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_endpoint: Option<String>,
    /// How the run's `run` execution ended when it ended ABORTED, FAILED or TIMED_OUT before the
    /// run finished: the run-ended reaper writes it with the run's `cleared` status.
    // Boxed (wire-identical) so the item grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted: Option<Box<crate::orchestration::RunAbortedPayload>>,
    /// Protocol 1.38.0: the id of the run a follow-up run continues from, written when control-api creates the run from a start
    /// request that carries `continueFrom`. Absent for an ordinary run and for an item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_from: Option<String>,
    /// Protocol 1.90.0 (issue 1396): the controller role (a role ARN of the stage's `CONTROLLER_PRINCIPALS`) that started this run from
    /// another owner's run (a follow-up, a resume or a retry), written by control-api when it creates the run. The run is the source run's
    /// owner's (`owner_principal_arn`). Absent for every run its owner started and for every item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_principal_arn: Option<String>,
    /// Why the run is `paused` or `stalled`, as a short code, a colon and a plain sentence (`total_time: the run used the 24 hours it
    /// was given`). Written by `finalize` with the status. Protocol 1.73.0 (issue 1107): a `blocked` run's too, written by `mark-blocked` with
    /// the status: the code `blocked` and the first 1,000 characters of the reason of its `goal.blocked` event. Absent for every other status,
    /// for a held run that never started, and for an item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
    /// How a `paused` or `stalled` run can go on; `none` for a `blocked` run with a `status_reason` (protocol 1.73.0, issue 1107).
    /// Written with `status_reason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_mode: Option<crate::goal::ResumeMode>,
    /// The number of the run's last slice (the session the run ended in, or is in now); absent for a run of one session written before the
    /// member existed. `start-session` writes it when it starts a slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<u32>,
    /// The total seconds the run may use across its slices, copied from the start request; absent means the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_run_s: Option<u32>,
    /// The engine the start request named, written when control-api creates the run. Absent means Cline: a run whose request named
    /// no engine, and every item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// The copy the service read back from a stopped session's storage and chose to go on from. `next-slice`
    /// writes it only for a copy it uses, and only over none or over one of an earlier session; control-api serves it for the newest
    /// copy of the run until a later session saves one of its own. A copy that was read back and not used is not named here: it is
    /// found by its session's key. Absent for a run that used no such copy.
    // Boxed (wire-identical) so the item grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_copy: Option<Box<RecoveredCopyRef>>,
    /// When the user's keep-the-work cancel was recorded (RFC 3339 UTC). control-api writes it once, on a run that is
    /// `active`, in one write with the harness event that says so. It is the one durable record of that cancel: the slice loop of run-session
    /// starts no further session while it is set and delivers what exists, and worker-api hands a Cancel to the run's session on every events
    /// answer. Absent for a run that was never cancelled that way and for every item written before the member existed. It stays on the item
    /// as history when the run has ended; a discard does not remove it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    /// Issue 1420 (protocol 1.90.0, the callback pause): the pause the run waits in before a new session, while it waits.
    /// run-session's op `pause-wait` writes it, only while the run is `active` and no cancel is recorded, with the task token of the run
    /// machine's callback task `PauseCheck`; each retry of that task overwrites it. The `start-session` of the session it names removes
    /// it, and only when it still names that session, so the start after an expired pause never erases the pause that follows. control-api's
    /// cancel ends the wait of the token it reads. Absent for a run that waits no pause and for every item written before the member existed.
    // Boxed (wire-identical) so the item grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_wait: Option<Box<PauseWait>>,
    /// Protocol 1.71.0: the backend version the stage reported when control-api created the run, `N.NN` as `ham` shows it beside
    /// its own (the stage's release label when it holds one for the source tree it runs, else the version compiled into control-api).
    /// control-api writes it once, in the creation; run-session carries it into the delivery's evidence (EVIDENCE.md and `evidence/direct.json`).
    /// It is the version that started the run: a stage updated while the run worked delivers it with its later version. Absent for an item
    /// written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_version: Option<String>,
    /// Issue 1145 (protocol 1.71.0): the start condition of a held run. control-api writes it when the run is queued; run-session removes
    /// it in the one conditional write that launches the run (the run is `active` and holds the member), before the run's execution
    /// starts. A run waits while it is `active` and holds it; the run machine's `prepare` refuses such a run.
    // Boxed (wire-identical) so the item grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_when: Option<Box<crate::api::v1::StartWhen>>,
    /// Issue 1157 (protocol 1.76.0): how many files the start request listed in `uploads`. control-api writes it once, in the creation, and
    /// only for a request that lists any; the run's summary carries it, and run-session reads it at the run's end. Absent for a run without
    /// uploads and for every item written before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploads: Option<u32>,
    /// Protocol 1.77.0: why the run waited for the stage's update. control-api writes it with the run when a deploy holds the
    /// stage and the start asked to wait (the run then holds a `startWhen` whose `at` is the time of the request, equal to `since`: it waits
    /// for nothing but the update, and a run-session that predates the queue starts it at once); run-session writes it once when a held
    /// run's own condition came true while a deploy held the stage. It stays on the item when the run has started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_wait: Option<UpdateWait>,
    /// Issue 1245 (protocol 1.82.0): the session of a coordinator's watch the start request named (`watchSession`). control-api writes it
    /// once, in the creation; the run's summary carries it. Absent for a run without a session and for every item written before the member
    /// existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_session: Option<String>,
    /// Issue 1245 (protocol 1.82.0): the transition ids a reader of the session acknowledged, each once, at most
    /// [`crate::session_watch::MAX_WATCH_ACKS`]. control-api appends one with a conditional update of this one attribute
    /// (`POST /v1/runs/{runId}/watch/ack`); no other writer touches it. A new run (a retry or a resume included) starts with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_acks: Vec<String>,
    /// Empty is left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_tags: Vec<String>,
    /// Protocol 1.84.0: the schedule of the start request (`schedule`), for the scheduler and the summary. control-api writes it on the
    /// first run of a series and run-session copies it onto each next run (row R43).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Box<crate::api::v1::Schedule>>,
    /// Protocol 1.84.0: the run that started the schedule this run is a start of (`scheduledFrom` of the summary). run-session writes it on
    /// each next run of a series (row R43); the first run has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_from: Option<String>,
    /// Protocol 1.84.0: the ticket of the start request (`externalRef`), for the summary and the run list's search. control-api writes it
    /// once in the creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<Box<crate::api::v1::ExternalRef>>,
    /// Protocol 1.90.0: `true` when the start request asked for the stage's test-account access (`testAccount`) and control-api
    /// granted it (an operator principal on a stage with the authority), written by control-api when it creates the run. Absent for every
    /// other run and for every item written before the member existed; `false` is never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_account: Option<bool>,
    /// Protocol 1.90.0 (issue 1413): why the repository part of the run's delivery failed (`deliveryProblem`), written by `finalize` for a
    /// run whose push-pr failed, before its status moves. Absent for every other run and for an item written before the member existed.
    // Boxed (wire-identical) so the item grows by a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_problem: Option<Box<crate::delivery_problem::DeliveryProblem>>,
    /// Protocol 1.94.0 (issue 1527): the start asked for the delivery before the test report (the query word `reportAfter`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_after: bool,
    pub version: u64,
}

/// Issue 1420 (protocol 1.90.0): the pause a run waits in before a new session ([`RunItem::pause_wait`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PauseWait {
    /// The pause id: the number of the session the pause comes before. The start of that session removes the record only when it still
    /// names this session.
    pub session: u32,
    /// When the pause ends at the latest (RFC 3339 UTC): its start plus its seconds.
    pub ends_at: String,
    /// The task token of the run machine's wait (`PauseCheck`). It can end the pause early or let it run out, nothing more: the run's
    /// cancel flag decides what follows. Never leaves the service: the run's summary carries [`crate::api::v1::RunPause`] without it.
    pub task_token: String,
}

/// The record of a run's wait for the stage's update ([`RunItem::update_wait`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWait {
    /// When the run began to wait (RFC 3339, UTC).
    pub since: String,
    /// The run the stage queued before this one, for a start queued during the update: after the update this run starts only once that
    /// run has left the queue (started, or ended without starting; then the run before that one counts). Absent for the first run of the
    /// queue and for a held run whose own condition came true during the update. Never shown to the caller: it may be another caller's run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<String>,
}

/// Whether `v` has the form of a backend version (`RunItem::backend_version`, issue 1135): `N.NN`, one to four digits, a dot and two digits.
pub fn backend_version_ok(v: &str) -> bool {
    match v.split_once('.') {
        Some((major, counter)) => {
            (1..=4).contains(&major.len())
                && counter.len() == 2
                && major
                    .bytes()
                    .chain(counter.bytes())
                    .all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

/// The read-back copy a run goes on from ([`RunItem::recovered_copy`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveredCopyRef {
    /// The session whose storage was read.
    pub session: u32,
    /// `runs/<run>/agents/recovery/turns/<session>/recovery.bundle`.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    /// The commit of the copy.
    pub head_sha: String,
    /// When the service chose it, RFC 3339 UTC.
    pub at: String,
    /// The time of the newest write in the tree, when the worker reported one. It is shown, never used to choose a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_write_at: Option<String>,
    pub bundle_bytes: u64,
}

/// `RUN#<runId>` / `GOAL#root` or `GOAL#<taskId>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalItem {
    pub run_id: String,
    /// `None` for the run-level goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub objective: String,
    pub requirements: Vec<String>,
    pub spec_sha256: String,
    pub acceptance_sha256: String,
    pub status: GoalStatus,
    pub phase: GoalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_blocker_fingerprint: Option<String>,
    #[serde(default)]
    pub same_blocker_streak: u32,
    #[serde(default)]
    pub empty_turn_streak: u32,
    #[serde(default)]
    pub exec_failure_streak: u32,
    /// Escalation ladder rung within the blocked audit (0-2).
    #[serde(default)]
    pub ladder_rung: u32,
    #[serde(default)]
    pub evaluator_verdicts: Vec<VerdictRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(default)]
    pub tokens_used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_clock_budget_s: Option<u64>,
    #[serde(default)]
    pub time_used_s: u64,
    #[serde(default)]
    pub turn_count: u32,
    pub version: u64,
}

/// `RUN#<runId>` / `AGENT#<agentId>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentItem {
    pub run_id: String,
    pub agent_id: String,
    pub task_id: String,
    pub attempt: u32,
    pub runtime_arn: String,
    pub runtime_session_id: String,
    pub generation: u32,
    pub engine: Engine,
    pub engine_version: String,
    pub transport: Transport,
    pub model_id: String,
    pub pool: String,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<String>,
    /// Credential binding for `/internal/creds`; written by the dispatcher when it mints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creds: Option<CredsBinding>,
    /// The microVM generation on this agent's sessions: 1 at the first turn, one more at
    /// every planned handoff, lost-turn recovery or fresh session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_generation: Option<u32>,
    /// When the current generation started (the dispatcher's clock); its remaining lifetime is
    /// the runtime's `maxLifetime` less the time since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_started_at: Option<String>,
    /// The runtime version of the agent's run (evidence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// The endpoint (the qualifier) every call on this agent's session uses; absent: `live`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_endpoint: Option<String>,
    /// The engine-policy version whose route picked the session's engine; absent when the engine
    /// came from the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_policy_version: Option<u32>,
    /// The harness's own controls this agent takes: `message.next` and `message.now` (`messages::MESSAGE_NEXT_CONTROL`,
    /// `MESSAGE_NOW_CONTROL`), written at registration. control-api refuses a message to a run whose Agent lists none (409
    /// `no-message-control`: a run on an image that cannot take one). Absent on an item written before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harness_controls: Vec<String>,
    /// The features of the worker image this agent runs: `transcript.v1` when agentd writes the stored conversation
    /// (`transcript::TRANSCRIPT_FEATURE`), written at registration beside `harnessControls`. The transcript route answers `unsupported`
    /// for a run whose Agent lists none. Absent on an item written before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// The machine kind this agent's session runs on: `microvm` or `instances` (`direct::ComputeMode::word`). Written
    /// once, when the session starts, from the user's choice and the stage's policy; a retry reads it back and never decides again. Absent on an
    /// item written before: the microVM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute: Option<String>,
    /// The AgentCore capacity provider of an `instances` session (its id, `<name>-<10 characters>`): what `DeleteCapacityProviderSession` needs
    /// beside `runtime_session_id` to end the session and its billing. Absent for the microVM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_provider_id: Option<String>,
    /// Written only with the rotation to a new slice; absent on every other item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce_ciphertext: Option<String>,
    /// The session generation that may no longer act on the run. worker-api writes it when the worker of the
    /// current session gives notice that the session is being ended, and run-session writes it before it stops a session that left no
    /// result; the same write revokes the credential refresh. While it equals `session_generation`, worker-api refuses that session's
    /// credentials, heartbeats, turn-complete and message calls, and stores its events without handing out a control. The next session has
    /// a higher generation, so the member stays as it is when the item moves on. Absent on an item no session of which was fenced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fenced_generation: Option<u32>,
    /// `false` when the run switched off reading a stopped session's storage back
    /// (`StartDirectRunRequest.recoverAfterStop`). `start-session` copies it from the stored request, so worker-api finds it on the item
    /// it reads anyway and leaves the worker's notice of an end without effect. Absent means on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recover_after_stop: Option<bool>,
    /// Protocol 1.94.0 (issue 1527): the session makes its test report after its turn-complete, so it keeps its credentials while the run is
    /// delivered. worker-api sets it with that turn-complete; it ends with the credential binding, and the next session starts without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_open: bool,
    pub version: u64,
}

/// What `/internal/creds` checks before it re-mints: the current nonce (stored only as
/// SHA-256), the revocation flag, and the tags and session policy it must reproduce exactly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CredsBinding {
    /// Lowercase hex SHA-256 of the current refresh nonce.
    pub nonce_sha256: String,
    pub revoked: bool,
    /// Session tags besides run, agent and engine (which the Agent item already holds).
    pub tenant: String,
    pub mode: String,
    /// The inline STS session policy (JSON) that narrows Bedrock to the leased models.
    pub session_policy: String,
    /// Lowercase hex SHA-256 of the run's completion key: the secret that only agentd holds and that worker-api
    /// requires on `/internal/events` and `/internal/turn-complete`, so that the engine, which holds the same session credentials, cannot
    /// complete a turn or write events itself. The key is derived from the run's first nonce ([`CredsBinding::completion_key`]) and is
    /// never stored; this is the hash of it. Absent on an item written before this version: such a run is accepted as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_key_sha256: Option<String>,
    /// Protocol 1.57.0: `true` when this run's agentd sends the version records of its end-of-run objects (`TurnCompleteRequest.outputPins`)
    /// and the service must read those versions, never the current object. run-session sets it when it launches the session, from the same code
    /// that stores the completion key; a request cannot set or clear it. Absent on an item written before this version: such a run is read as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_pins_required: Option<bool>,
}

/// The request header that carries the completion key to `/internal/events` and `/internal/turn-complete`.
pub const COMPLETION_KEY_HEADER: &str = "x-hamh-completion-key";

/// What worker-api finds when it compares the key a request carries with the one the run's Agent item names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKeyCheck {
    /// The item names no key (it was written before the key existed): the request is accepted as it was.
    Legacy,
    /// The request carries the run's key.
    Valid,
    /// The item names a key and the request carries none, or another one, or one that is not a key.
    Refused,
}

impl CredsBinding {
    pub fn hash_nonce(nonce: &str) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(nonce.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// True when `nonce` is the current one; an empty nonce never matches.
    pub fn nonce_matches(&self, nonce: &str) -> bool {
        !nonce.is_empty() && Self::hash_nonce(nonce) == self.nonce_sha256
    }

    /// The run's completion key: lowercase hex SHA-256 of a fixed label, a zero byte and the bytes of the run's FIRST nonce. The first nonce is
    /// made once by run-session and handed to agentd in the invocation; later refreshes rotate the nonce and leave the key as it was. Only
    /// run-session and agentd ever hold the nonce, so only they can make the key; the engine is given neither.
    pub fn completion_key(first_nonce: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"hamh-completion-key-v1\0");
        h.update(first_nonce.as_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Whether the service reads the run's end-of-run objects by the version records agentd sent.
    pub fn output_pins_required(&self) -> bool {
        self.output_pins_required == Some(true)
    }

    /// Lowercase hex SHA-256 of a completion key, as the Agent item stores it.
    pub fn hash_completion_key(key: &str) -> String {
        Self::hash_nonce(key)
    }

    /// Compares the key a request carried with the item's. The comparison does not stop at the first byte that differs.
    pub fn check_completion_key(&self, presented: Option<&str>) -> CompletionKeyCheck {
        let Some(want) = self.completion_key_sha256.as_deref() else {
            return CompletionKeyCheck::Legacy;
        };
        let Some(key) = presented.filter(|k| !k.is_empty()) else {
            return CompletionKeyCheck::Refused;
        };
        let got = Self::hash_completion_key(key);
        let same = got.len() == want.len()
            && got
                .bytes()
                .zip(want.bytes())
                .fold(0u8, |diff, (a, b)| diff | (a ^ b))
                == 0;
        if same {
            CompletionKeyCheck::Valid
        } else {
            CompletionKeyCheck::Refused
        }
    }
}

/// `RUN#<runId>` / `TURN#<agentId>#<n>`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnItem {
    pub run_id: String,
    pub agent_id: String,
    pub n: u32,
    /// KMS ciphertext of the Step Functions task token.
    pub task_token_ciphertext: String,
    pub started_at: String,
    /// Set by the dispatcher once InvokeAgentRuntime accepted the turn (a retry never re-invokes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_result_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_class: Option<TurnClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Engine-reported tokens; absent when the engine reported none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Protocol 1.90.0 (issue 1335): the newest usage so far that a heartbeat of the turn's session reported while the turn was open
    /// (`HeartbeatRequest.usage`), never lower than the one stored in any count and never written once the turn has `usage`, which replaces
    /// it for every reader ([`TurnItem::counted_usage`]). Absent while no heartbeat carried a figure and on an item from before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_usage: Option<Usage>,
    /// Protocol 1.95.0: the turn's tokens by model and size of request (`usageByModel` of its turn-complete, or of the
    /// newest heartbeat while it is open). Absent on an item of an earlier worker.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage_by_model: Vec<ModelUsage>,
    /// Protocol 1.94.0 (issue 1527): KMS ciphertext of the task token of the state that waits for the report after the delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_token_ciphertext: Option<String>,
    /// Protocol 1.94.0 (issue 1527): agentd's record of the report it stored after the turn ended (`ReportCompleteRequest.report`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_pin: Option<crate::output_pins::OutputPin>,
    /// Protocol 1.94.0 (issue 1527): when worker-api took the `report-complete` of the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_ended_at: Option<String>,
    /// SHA-256 of the compiled rules manifest used on this turn.
    pub rules_digest: String,
    /// The turn's role slug, written by the dispatcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The turn's rules manifest, written with `rulesDigest` at turn-complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_manifest: Option<crate::runtime::RulesManifest>,
    /// The agent's microVM generation this turn runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_session_id: Option<String>,
    /// The runtime version the turn was invoked on (evidence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// The endpoint (the qualifier) the turn was invoked at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_endpoint: Option<String>,
    /// The committed head the turn starts from (the previous turn's `lastCommitSha`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumePath>,
    /// Why a new generation started or took the slow path, for example `planned-handoff`,
    /// `session-lost`, `storage-reset`, `head-mismatch` or `dirty-worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_reason: Option<String>,
    /// The HEAD the dispatcher's workspace probe found in session storage (`none` without one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Set by the sweeper when the turn stayed in flight without a heartbeat for 600 s:
    /// the session died, so the next dispatch recovers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_at: Option<String>,
    /// The Region the engine called the model in, when the goal step chose a route (1.22.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// The attempt on this route when the fault ended the turn (1 is the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// The ladder level the turn ran at: 1 same route, 2 another route, 3 another model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_level: Option<u8>,
    /// The `ROUTELADDER` version the run froze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ladder_version: Option<u32>,
    /// The longest silence, in seconds, between two engine updates in the turn (agentd's metric).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_silent_gap_s: Option<u32>,
    /// The output-token cap dispatch resolved for the turn,
    /// written with the item so a retried dispatch sends the same cap and a
    /// catalog change never moves a running agent (1.24.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// The context window dispatch resolved for the turn,
    /// written with the item so a retried dispatch sends the same window (1.25.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    /// The transport of the engine dispatch resolved for the turn, written with `engine` so a retried
    /// dispatch reads the engine, its transport and the policy row from this one item (1.25.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    /// The engine-policy version whose route picked `engine`; absent when the engine came from the
    /// run or the ladder member (1.25.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_policy_version: Option<u32>,
    /// The millisecond (Unix epoch) the first attempt of dispatch created this item (1.25.0). The
    /// turn's `context.changed` takes the time of its ULID from it, so the id sorts after every
    /// event written before the turn (viewers read `SK > :after`, so an older id would be skipped by
    /// a poll that already moved its cursor) and a retried dispatch writes the same item. Absent on
    /// an item from before, which falls back to the second of `startedAt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    pub version: u64,
}

impl TurnItem {
    /// Issue 1335: the tokens every reader counts for this turn: the usage the turn reported at its end, else the newest live figure a
    /// heartbeat of its session reported (`liveUsage`), and never less than its sums by model. `None` while none is stored. One reader, so no
    /// route counts a turn differently.
    pub fn counted_usage(&self) -> Option<Usage> {
        let sums = self.usage_by_model.iter().map(|s| s.usage);
        let told = self.usage.or(self.live_usage);
        told.into_iter()
            .chain(sums.reduce(Usage::plus))
            .reduce(Usage::most)
    }

    /// Issue 1335: the turn is still open and its tokens are a live figure: no `usage`, a `liveUsage`, and neither `endedAt` nor `lostAt`.
    pub fn live_open(&self) -> bool {
        self.usage.is_none()
            && self.live_usage.is_some()
            && self.ended_at.is_none()
            && self.lost_at.is_none()
    }
}

/// `RUN#<runId>` / `CTRL#<agentId>#<controlId>`: a steer, cancel or approval answer queued for one
/// agent. `/internal/events` hands each out once: the response that delivers it first
/// sets `deliveredAt` by a conditional update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControlItem {
    pub run_id: String,
    pub agent_id: String,
    /// A ULID.
    pub control_id: String,
    pub control: PendingControl,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
}

/// `EVT#<runId>#<shard>` / `<eventId>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventItem {
    pub envelope: Envelope,
}

impl EventItem {
    pub fn shard(&self) -> u8 {
        event_shard(self.envelope.authority, self.envelope.agent_id.as_deref())
    }
}

/// `RUN#<runId>` / `ART#<artifactId>`; immutable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactItem {
    pub run_id: String,
    pub artifact_id: String,
    pub kind: ArtifactKind,
    pub s3_uri: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Repository allowlist entry, changed only by `ham-admin repos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepoAllowItem {
    pub target: RepoTarget,
    pub added_by: String,
    pub added_at: String,
}

/// `IDEM#<principalArn>#<key>` / `META`: one `POST /v1/runs` `Idempotency-Key` claim.
/// Field names avoid `ownerPrincipalArn` and `createdAt`, so the claim stays out of the sparse GSI1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IdempotencyItem {
    pub principal_arn: String,
    pub idempotency_key: String,
    pub run_id: String,
    /// SHA-256 of the canonical request; a reuse of the key with another request is refused.
    pub request_sha256: String,
    pub claimed_at: String,
}

impl Keyed for RunItem {
    fn key(&self) -> Key {
        key(keys::run_pk(&self.run_id), keys::META)
    }
}
impl Keyed for GoalItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            keys::goal_sk(self.task_id.as_deref()),
        )
    }
}
impl Keyed for AgentItem {
    fn key(&self) -> Key {
        key(keys::run_pk(&self.run_id), keys::agent_sk(&self.agent_id))
    }
}
impl Keyed for TurnItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            keys::turn_sk(&self.agent_id, self.n),
        )
    }
}
impl Keyed for ControlItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            keys::control_sk(&self.agent_id, &self.control_id),
        )
    }
}
impl Keyed for EventItem {
    fn key(&self) -> Key {
        key(
            keys::event_pk(&self.envelope.run_id, self.shard()),
            self.envelope.event_id.clone(),
        )
    }
}
impl Keyed for crate::decisions::DecisionsItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            crate::decisions::decisions_sk(&self.agent_id),
        )
    }
}
/// Issue 763: the history row; the pointer's key is [`crate::risk_decision::RiskDecisionItem::pointer_key`].
impl Keyed for crate::risk_decision::RiskDecisionItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            keys::risk_decision_sk(&self.decided_at, &self.decision_id),
        )
    }
}
impl Keyed for ArtifactItem {
    fn key(&self) -> Key {
        key(
            keys::run_pk(&self.run_id),
            keys::artifact_sk(&self.artifact_id),
        )
    }
}
impl Keyed for RepoAllowItem {
    fn key(&self) -> Key {
        key(keys::repo_allow_pk(&self.target), keys::META)
    }
}
impl Keyed for IdempotencyItem {
    fn key(&self) -> Key {
        key(
            keys::idempotency_pk(&self.principal_arn, &self.idempotency_key),
            keys::META,
        )
    }
}

/// Every item type, tagged by `entity`; `items.schema.json` is this type's schema.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "entity", rename_all = "camelCase")]
pub enum StoreItem {
    // Boxed: the Run item grew past the size clippy accepts for the largest variant (release 5.49 added the backend version and the start
    // condition). The wire form is unchanged.
    Run(Box<RunItem>),
    Goal(GoalItem),
    // Boxed: the Agent item grew past the size clippy accepts for the largest variant. The
    // wire form is unchanged.
    Agent(Box<AgentItem>),
    Turn(Box<TurnItem>),
    Control(ControlItem),
    Event(EventItem),
    Artifact(ArtifactItem),
    RepoAllow(RepoAllowItem),
    Idempotency(IdempotencyItem),
    /// Protocol 1.38.0: one message of the user (`MSG#<id>`).
    Message(Box<MessageItem>),
    /// Protocol 1.38.0: the item every message transition of a run goes through (`MSGCTL`).
    MessageCtl(Box<MessageCtlItem>),
    /// Protocol 1.38.0: an owner's admissions in one clock minute.
    OwnerRate(OwnerRateItem),
    /// Protocol 1.83.0 (issue 1262): the newest decision records an agent of the run posted (`DECISIONS#<agent>`).
    Decisions(Box<crate::decisions::DecisionsItem>),
    /// Protocol 1.90.0: a person's decision on the run's risk report, the history row (`RISKDEC#<decidedAt>#<decisionId>`) and
    /// the pointer (`RISKID#<decisionId>`) with the same members.
    RiskDecision(Box<crate::risk_decision::RiskDecisionItem>),
}

impl Keyed for StoreItem {
    fn key(&self) -> Key {
        match self {
            StoreItem::Run(i) => i.key(),
            StoreItem::Goal(i) => i.key(),
            StoreItem::Agent(i) => i.key(),
            StoreItem::Turn(i) => i.key(),
            StoreItem::Control(i) => i.key(),
            StoreItem::Event(i) => i.key(),
            StoreItem::Artifact(i) => i.key(),
            StoreItem::RepoAllow(i) => i.key(),
            StoreItem::Idempotency(i) => i.key(),
            StoreItem::Message(i) => i.key(),
            StoreItem::MessageCtl(i) => i.key(),
            StoreItem::OwnerRate(i) => i.key(),
            StoreItem::Decisions(i) => i.key(),
            StoreItem::RiskDecision(i) => i.key(),
        }
    }
}

/// Issue 309: the pure plan of the one append point of an event shard. Each writer (worker-api, run-session, control-api) reads the
/// shard's head item ([`keys::EVENT_HEAD_SK`]), finds which offered events are stored already, and asks [`plan_append`] what to write:
/// every event gets the next per-shard sequence number (`SEQ`, from 1, with no holes), an event whose id is at or below the shard's largest
/// stored id (`LAST`) and is not stored is behind (a harness writer re-mints it above `LAST`; worker-api refuses a batch that holds one and
/// no stored event), and the work is split into transactions within the documented TransactWriteItems limits. Nothing here is a serde type:
/// the head's `SEQ`, `LAST` and `BASE` and each event's `SEQ` are raw key attributes, written the way `PK` and `SK` are.
pub mod append {
    use super::EventItem;
    use serde_json::Value;

    /// The error code of worker-api's 409 answer to a batch of `/internal/events` that holds an event below the shard's newest stored id
    /// and no stored event: nothing of the batch was stored, and agentd re-mints it above the shard's tail.
    pub const EVENT_BEHIND_SHARD: &str = "event-behind-shard";

    /// The most actions of one TransactWriteItems (the API reference).
    pub const TRANSACT_MAX_ACTIONS: usize = 100;
    /// The most aggregate item bytes of one TransactWriteItems: 4 MB (the API reference).
    pub const TRANSACT_MAX_BYTES: usize = 4 * 1024 * 1024;
    /// The bytes a head item is counted at: more than `PK` (a run id of up to 64 characters), `SK`, `SEQ`, `LAST` and `BASE` can take.
    pub const HEAD_BYTES_MAX: usize = 256;
    /// The bytes a re-mint pointer is counted at: more than `PK`, `SK` (`#MINT#` and an id) and `ID` can take.
    pub const MINT_POINTER_BYTES_MAX: usize = 256;
    /// The bytes the raw `SEQ` attribute of an event takes at its widest: the name (3) and a 20-digit number (10 + 1).
    pub const SEQ_ATTRIBUTE_BYTES_MAX: usize = 3 + 11;

    /// What a writer read of a shard's head: the item `#HEAD` (`exists`), or, for a shard without one, the newest stored sort key
    /// ([`ShardHead::from_tail`]): an absent head does not mean an empty shard.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct ShardHead {
        /// `SEQ`: the last sequence number given (0 before the first).
        pub seq: u64,
        /// `LAST`: the largest stored event id.
        pub last: Option<String>,
        /// `BASE`: the newest event id stored before the head existed.
        pub base: Option<String>,
        /// The head item exists: the next append is conditioned on its `SEQ`, else on `attribute_not_exists(SEQ)`.
        pub exists: bool,
    }

    impl ShardHead {
        /// The head of a shard that has no head item yet, from its newest stored sort key: `LAST` and `BASE` are that key.
        pub fn from_tail(tail: Option<String>) -> Self {
            Self {
                seq: 0,
                last: tail.clone(),
                base: tail,
                exists: false,
            }
        }
    }

    /// One offered event: its id, its item's bytes ([`event_item_bytes`]) and whether the writer found it stored (its id at or below
    /// `LAST` is stored, or its `#MINT#` pointer exists).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Offer {
        pub id: String,
        pub bytes: usize,
        pub stored: bool,
    }

    /// The actions and bytes a writer adds to the first transaction (a status update, the Run and Goal items).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Reserve {
        pub actions: usize,
        pub bytes: usize,
    }

    /// One event the plan writes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Placed {
        /// Its place in the offered events.
        pub index: usize,
        /// The id it is stored under.
        pub id: String,
        /// The id the writer gave, when the append point re-minted it: a `#MINT#` pointer from that id goes into the same transaction.
        pub minted_from: Option<String>,
        /// Its `SEQ`.
        pub seq: u64,
    }

    /// One TransactWriteItems: the head update and the events' puts (and their pointers).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Chunk {
        /// The condition of the head update: `SEQ = :old`, or `attribute_not_exists(SEQ)` for `None`.
        pub expect_seq: Option<u64>,
        /// The head's `SEQ` after the chunk.
        pub seq: u64,
        /// The head's `LAST` after the chunk: the id of its last event.
        pub last: String,
        /// The head's `BASE`, set by the first append to a shard that held events before the head existed.
        pub base: Option<String>,
        pub events: Vec<Placed>,
        /// The actions of the transaction, the head update and the reserve included.
        pub actions: usize,
        /// The item bytes of the transaction as DynamoDB counts them, the head and the reserve included.
        pub bytes: usize,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct AppendPlan {
        pub chunks: Vec<Chunk>,
        /// The places of offered events that are stored already: duplicates, dropped (the first stored copy wins).
        pub stored: Vec<usize>,
        /// The places of the second and later copies of one id in the offered events, dropped.
        pub repeated: Vec<usize>,
        /// The places of behind events (at or below `LAST` and not stored): the plan re-mints them.
        pub behind: Vec<usize>,
    }

    impl AppendPlan {
        /// worker-api's rule: a batch that holds a behind event and no stored event is refused whole, with nothing written. Once an
        /// event of the batch is stored (a retry after a lost answer, a later chunk after another writer moved the shard) nothing can be
        /// undone, and the behind events are re-minted instead.
        pub fn refuses(&self) -> bool {
            !self.behind.is_empty() && self.stored.is_empty()
        }
    }

    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    const RAND_MASK: u128 = (1 << 80) - 1;
    const MS_MASK: u64 = (1 << 48) - 1;
    /// The smallest step between the id a re-mint follows and the id it makes; a hash of the offered id adds up to 2^40 more. Another
    /// writer that counts up from the same id one at a time (a session whose clock is behind) needs more than 2^32 ids to reach it.
    const MINT_STEP_MIN: u128 = 1 << 32;

    fn encode(ms: u64, rand: u128) -> String {
        let v = (u128::from(ms & MS_MASK) << 80) | (rand & RAND_MASK);
        (0..26)
            .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
            .collect()
    }

    fn decode(id: &str) -> Option<(u64, u128)> {
        if !crate::common::is_ulid(id) {
            return None;
        }
        let v = id.bytes().try_fold(0u128, |acc, c| {
            CROCKFORD
                .iter()
                .position(|x| *x == c)
                .map(|i| (acc << 5) | i as u128)
        })?;
        Some(((v >> 80) as u64 & MS_MASK, v & RAND_MASK))
    }

    /// The id the append point gives a behind event: the next id after `after` with the clock `now_ms`. A clock ahead of `after` takes its
    /// own millisecond; a clock at or behind it stays in `after`'s millisecond (the next one when its random part is full). The random
    /// part comes from a hash of `offered`, so the same offered id gets the same id and two of them get different ones.
    pub fn mint_after(after: &str, now_ms: u64, offered: &str) -> String {
        let hash = u128::from(super::fnv1a64(offered.as_bytes()));
        let now_ms = now_ms & MS_MASK;
        match decode(after) {
            Some((ms, _)) if now_ms > ms => encode(now_ms, hash & ((1 << 40) - 1)),
            Some((ms, rand)) => {
                let sum = rand + MINT_STEP_MIN + (hash & ((1 << 40) - 1));
                if sum <= RAND_MASK {
                    encode(ms, sum)
                } else {
                    encode((ms + 1) & MS_MASK, sum - RAND_MASK - 1)
                }
            }
            None => encode(now_ms, hash & ((1 << 40) - 1)),
        }
    }

    /// The plan of one append to a shard whose head is `head`: `offers` in any order, `now_ms` the writer's clock (for a re-minted id),
    /// `reserve` what the writer adds to the first transaction. The offers are sorted by id and a repeated id is dropped; a stored one is
    /// a duplicate; the rest are new (above `LAST`) or behind (at or below it). New events keep their ids; behind events are re-minted
    /// after the largest id of the plan, in the order of their ids, each with a pointer from the id it was offered under. The events then
    /// get consecutive sequence numbers from the head's `SEQ` + 1, and are cut into transactions of at most [`TRANSACT_MAX_ACTIONS`]
    /// actions and [`TRANSACT_MAX_BYTES`] bytes, the head update in each; a transaction holds at least one event.
    pub fn plan_append(
        head: &ShardHead,
        offers: &[Offer],
        now_ms: u64,
        reserve: Reserve,
    ) -> AppendPlan {
        let mut order: Vec<usize> = (0..offers.len()).collect();
        order.sort_by(|a, b| offers[*a].id.cmp(&offers[*b].id).then(a.cmp(b)));
        let mut plan = AppendPlan::default();
        let mut new: Vec<usize> = Vec::new();
        let mut behind: Vec<usize> = Vec::new();
        let mut prev: Option<&str> = None;
        for i in order {
            let o = &offers[i];
            if prev == Some(o.id.as_str()) {
                plan.repeated.push(i);
                continue;
            }
            prev = Some(o.id.as_str());
            if o.stored {
                plan.stored.push(i);
            } else if head
                .last
                .as_deref()
                .is_some_and(|last| o.id.as_str() <= last)
            {
                behind.push(i);
            } else {
                new.push(i);
            }
        }
        plan.stored.sort_unstable();
        plan.repeated.sort_unstable();
        plan.behind.clone_from(&behind);
        plan.behind.sort_unstable();
        let mut placed: Vec<(Placed, usize)> = Vec::with_capacity(new.len() + behind.len());
        let mut seq = head.seq;
        let mut tail: Option<String> = head.last.clone();
        for i in new {
            seq += 1;
            tail = Some(offers[i].id.clone());
            placed.push((
                Placed {
                    index: i,
                    id: offers[i].id.clone(),
                    minted_from: None,
                    seq,
                },
                offers[i].bytes,
            ));
        }
        for i in behind {
            seq += 1;
            let id = mint_after(tail.as_deref().unwrap_or_default(), now_ms, &offers[i].id);
            tail = Some(id.clone());
            placed.push((
                Placed {
                    index: i,
                    id,
                    minted_from: Some(offers[i].id.clone()),
                    seq,
                },
                offers[i].bytes + MINT_POINTER_BYTES_MAX,
            ));
        }
        let mut expect = head.exists.then_some(head.seq);
        let mut base = if head.exists { None } else { head.base.clone() };
        let mut first = true;
        let mut rest = placed.into_iter().peekable();
        while rest.peek().is_some() {
            let (mut actions, mut bytes) = (1 + reserve_actions(first, reserve), HEAD_BYTES_MAX);
            if first {
                bytes += reserve.bytes;
            }
            let mut events = Vec::new();
            while let Some((p, b)) = rest.peek() {
                let cost = if p.minted_from.is_some() { 2 } else { 1 };
                if !events.is_empty()
                    && (actions + cost > TRANSACT_MAX_ACTIONS || bytes + b > TRANSACT_MAX_BYTES)
                {
                    break;
                }
                actions += cost;
                bytes += b;
                if let Some((p, _)) = rest.next() {
                    events.push(p);
                }
            }
            let (seq, last) = events
                .last()
                .map(|p| (p.seq, p.id.clone()))
                .unwrap_or_default();
            plan.chunks.push(Chunk {
                expect_seq: expect,
                seq,
                last,
                base: base.take(),
                events,
                actions,
                bytes,
            });
            expect = Some(seq);
            first = false;
        }
        plan
    }

    fn reserve_actions(first: bool, reserve: Reserve) -> usize {
        if first { reserve.actions } else { 0 }
    }

    /// How a cancelled chunk is read ([`Chunk::cancelled`]).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Cancelled {
        /// Only the head's condition failed: another writer appended first. Read the head again and plan again.
        HeadMoved,
        /// The puts of these offers (or their pointers) found an item: they are stored already. Plan again with them marked stored.
        Stored(Vec<usize>),
        /// Anything else: the writer's own condition, a conflict, a reason list that does not fit the chunk. The error it is today.
        Other,
    }

    impl Chunk {
        /// Reads the cancellation reasons of this chunk's TransactWriteItems, one per action in request order: the writer's `own` actions
        /// first, then the head update, then each event's put and, for a re-minted event, its pointer. An absent code and `None` are no
        /// error (the API reference).
        pub fn cancelled(&self, own: usize, reasons: &[Option<&str>]) -> Cancelled {
            const CCF: &str = "ConditionalCheckFailed";
            let failed = |r: &Option<&str>| !matches!(r, None | Some("None"));
            let expected = own
                + 1
                + self
                    .events
                    .iter()
                    .map(|p| if p.minted_from.is_some() { 2 } else { 1 })
                    .sum::<usize>();
            if reasons.len() != expected || reasons[..own].iter().any(failed) {
                return Cancelled::Other;
            }
            let mut stored = Vec::new();
            let mut i = own + 1;
            for p in &self.events {
                let n = if p.minted_from.is_some() { 2 } else { 1 };
                let mine = &reasons[i..i + n];
                if mine.iter().any(|r| failed(r) && *r != Some(CCF)) {
                    return Cancelled::Other;
                }
                if mine.iter().any(failed) {
                    stored.push(p.index);
                }
                i += n;
            }
            match reasons[own] {
                r if !failed(&r) && !stored.is_empty() => Cancelled::Stored(stored),
                // A head that moved and events found stored are read again in one pass: the next plan sees both.
                Some(CCF) if !stored.is_empty() => Cancelled::Stored(stored),
                Some(CCF) => Cancelled::HeadMoved,
                _ => Cancelled::Other,
            }
        }
    }

    /// The bytes of a number as DynamoDB counts them: about one per two significant digits, and one.
    fn number_bytes(n: &serde_json::Number) -> usize {
        let text = n.to_string();
        let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
        let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
        let significant = digits
            .trim_start_matches('0')
            .trim_end_matches('0')
            .len()
            .max(1);
        significant.div_ceil(2) + 1
    }

    /// The bytes of a value as DynamoDB counts them (the developer guide, "DynamoDB item sizes and formats"): a string its UTF-8 bytes,
    /// a number [`number_bytes`], a Boolean or null one byte, a list or map 3 bytes and each element's size and one byte; a map element's
    /// name counts too.
    fn value_bytes(v: &Value) -> usize {
        match v {
            Value::Null | Value::Bool(_) => 1,
            Value::Number(n) => number_bytes(n),
            Value::String(s) => s.len(),
            Value::Array(items) => 3 + items.iter().map(|x| value_bytes(x) + 1).sum::<usize>(),
            Value::Object(m) => {
                3 + m
                    .iter()
                    .map(|(k, x)| k.len() + value_bytes(x) + 1)
                    .sum::<usize>()
            }
        }
    }

    /// The bytes of an event's item as DynamoDB counts them: each top-level attribute's name and value, the keys `PK` and `SK`, and the
    /// raw `SEQ` at its widest. The 4 MB bound of a transaction is counted with this.
    pub fn event_item_bytes(item: &EventItem) -> usize {
        use super::Keyed as _;
        let key = item.key();
        let attributes = match serde_json::to_value(item) {
            Ok(Value::Object(m)) => m
                .iter()
                .map(|(k, x)| k.len() + value_bytes(x))
                .sum::<usize>(),
            _ => 0,
        };
        attributes + 2 + key.pk.len() + 2 + key.sk.len() + SEQ_ATTRIBUTE_BYTES_MAX
    }
}
