//! One in-memory world behind `Store`, `Blobs` and `Execution` for the chat-client routes.
//! A fake rejects what the real API rejects, with the API reference beside the check:
//!
//! - DynamoDB `Query` needs `Limit` of at least 1, and `BETWEEN` needs a lower bound that is not above the upper one
//!   (<https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Query.html>).
//! - A GSI1 page holds at most 100 rows and ends with a `LastEvaluatedKey` the next call must hand back; a key from another
//!   caller is refused (`DynamoStore` binds its `nextToken` to the caller).
//! - An index item is addressed by `OWNER#<sha256 of the caller>` and `SRCH#<createdAt>#<runId>`; the write is an `UpdateItem` whose
//!   `if_not_exists` leaves every field that is already there alone, and it reports whether it made or completed the item.
//! - An S3 ranged GET needs a first byte below the object size (HTTP 416 otherwise) and the key must exist (404 `NoSuchKey`)
//!   (<https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html>).
//! - A presigned URL lives at most 7 days (SigV4, <https://docs.aws.amazon.com/AmazonS3/latest/userguide/using-presigned-url.html>).
//! - The tag writers' `UpdateItem` goes through `ham_core::runtag::dynamo::expr_rejects` first and the fake panics on
//!   a refusal (a path set and removed in one expression, an empty set, a reserved word as a bare name, an unused or undefined placeholder,
//!   <https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Expressions.UpdateExpressions.html>). It then reads the spec's own
//!   text: the condition (`attribute_not_exists`, `attribute_exists`, `path = :value`, joined by AND and OR) is judged against the stored
//!   item, and SET and REMOVE act on a JSON image of the item, every right-hand side read from the item as it was before the update. A form
//!   it cannot read is a panic, so a changed spec fails a test instead of passing against a permissive fake. A condition that fails is
//!   `StoreError::Conflict` and changes nothing; an item that is absent is an empty image, so `if_not_exists` creates it, and it must hold
//!   `runId` and `createdAt` afterwards or the fake panics.
#![allow(dead_code, clippy::unwrap_used)]

use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, ObjectPrefix, RunUsage, Store, StoreError, TagRead,
    V1Request,
};
use ham_core::run_index::{RunIndexItem, owner_pk, search_sk};
use ham_core::runtag::dynamo::{Av, UpdateSpec, expr_rejects};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::direct_input::{InstructAction, InstructOrigin};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RepoAllowItem, RunItem,
    event_shard,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

pub const ME: &str = "arn:aws:sts::700000000011:assumed-role/Admin/testuser";
pub const OTHER: &str = "arn:aws:sts::700000000011:assumed-role/Admin/someone";
pub const BUCKET: &str = "hamh-direct-harness-700000000011";
/// A GSI1 page.
pub const PAGE: usize = 100;
/// Seven days, the longest a SigV4 URL can live.
const MAX_PRESIGN: Duration = Duration::from_secs(7 * 24 * 3600);
pub const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// A ULID built from a counter: sorts by `n`.
pub fn ulid(n: u64) -> String {
    const C: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut s = String::from("01M5A2R7K3");
    let mut rest = Vec::new();
    let mut v = n;
    for _ in 0..16 {
        rest.push(C[(v % 32) as usize] as char);
        v /= 32;
    }
    rest.reverse();
    s.extend(rest);
    s
}

/// `2026-10-15T13:00:00Z` plus `n` seconds (within the day range the tests use).
pub fn at(n: u64) -> String {
    control_api::ids::rfc3339(1_791_982_800 + n)
}

pub fn run_item(id: &str, owner: &str, status: &str, created: &str, target: Value) -> RunItem {
    serde_json::from_value(json!({
        "runId": id, "ownerPrincipalArn": owner, "promptSha256": "cd".repeat(32),
        "target": target, "status": status, "phase": "green",
        "enginePolicyVersion": 0, "createdAt": created, "version": 3
    }))
    .unwrap()
}

pub fn goal_item(run: &str, objective: &str) -> GoalItem {
    serde_json::from_value(json!({
        "runId": run, "objective": objective, "requirements": [], "specSha256": "", "acceptanceSha256": "",
        "status": "active", "phase": "green", "lastBlockerFingerprint": null, "sameBlockerStreak": 0,
        "emptyTurnStreak": 0, "execFailureStreak": 0, "ladderRung": 0, "evaluatorVerdicts": [],
        "tokensUsed": 0, "timeUsedS": 0, "turnCount": 0, "version": 1
    }))
    .unwrap()
}

pub fn agent_item(run: &str, model: &str, status: &str) -> AgentItem {
    serde_json::from_value(json!({
        "runId": run, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:700000000011:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{run}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": model,
        "pool": "direct", "status": status, "version": 1
    }))
    .unwrap()
}

/// An agent progress event of the direct agent (shard 28).
pub fn progress(run: &str, id: &str, ts: &str, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.into(),
        run_id: run.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 1,
        ts: ts.into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    }
}

/// A blocking `needs-input` question whose request id is its own event id.
pub fn question(run: &str, id: &str, ts: &str) -> Envelope {
    progress(
        run,
        id,
        ts,
        json!({
            "turn": 1, "kind": "needs-input", "text": "Needs your input", "requestId": id, "n": 1,
            "reason": "engine_stop", "title": "Cline stopped its own prompt", "stopOutcome": "stopped_engine_cancelled",
            "evidence": {"attempts": 2, "toolCalls": 41, "filesChanged": 3, "identicalCalls": 5, "failedTurns": null,
                         "lastError": null, "runS": 412, "sessions": 1},
            "lastMessage": "waiting", "files": [], "filesTotal": 0, "blocking": true,
            "options": ["continue_with_prompt", "new_session_with_prompt", "try_model", "finish"],
            "models": [], "recommended": null, "canContinue": true, "waitS": 1800, "expiresAt": "2026-10-15T14:11:07Z"
        }),
    )
}

pub fn message(run: &str, id: &str, ts: &str, text: &str) -> Envelope {
    progress(
        run,
        id,
        ts,
        json!({"turn": 1, "kind": "message", "text": text}),
    )
}

pub fn answer_control(
    run: &str,
    request: &str,
    text: Option<&str>,
    origin: InstructOrigin,
) -> ControlItem {
    ControlItem {
        run_id: run.into(),
        agent_id: "direct".into(),
        control_id: request.into(),
        control: PendingControl::Instruct {
            request_id: request.into(),
            action: InstructAction::ContinueWithPrompt,
            text: text.map(Into::into),
            model: None,
            origin,
        },
        created_at: "2026-10-15T13:42:00Z".into(),
        delivered_at: None,
    }
}

#[derive(Debug, Default)]
pub struct World {
    pub runs: Mutex<BTreeMap<String, RunItem>>,
    pub goals: Mutex<BTreeMap<String, GoalItem>>,
    pub agents: Mutex<Vec<AgentItem>>,
    pub events: Mutex<Vec<Envelope>>,
    pub controls: Mutex<Vec<ControlItem>>,
    /// Index items by (owner ARN, sort key).
    pub index: Mutex<BTreeMap<(String, String), RunIndexItem>>,
    pub objects: Mutex<BTreeMap<String, Vec<u8>>>,
    /// `Last-Modified` of an object as RFC 3339; an object not listed was written long ago.
    pub modified: Mutex<BTreeMap<String, String>>,
    pub presigned: Mutex<Vec<(String, Duration)>>,
    /// Issue 1146: every presigned PUT, as (key, size, base64 SHA-256, lifetime).
    pub presigned_puts: Mutex<Vec<(String, u64, String, Duration)>>,
    /// Issue 1176: the tag set of an object (`k=v`), by key: what a PUT with `x-amz-tagging` and a tagging call leave on it.
    pub object_tags: Mutex<BTreeMap<String, String>>,
    /// Issue 1176: a tagging call fails like a store that does not answer.
    pub tag_down: AtomicBool,
    /// Issue 1176: a tagging call of the one key named here fails like a store that does not answer, and leaves its tag set as it was;
    /// every other key is tagged.
    pub tag_fail_key: Mutex<Option<String>>,
    /// Review of issue 1176: `Execution::start` and `start_hold` fail with this error and start nothing.
    pub start_fails: Mutex<Option<StoreError>>,
    /// The version each presign was pinned to, in the order of `presigned`.
    pub presigned_versions: Mutex<Vec<Option<String>>>,
    /// Versions of objects that a newer object replaced at their key, by (key, version id), as a bucket that keeps versions
    /// still holds them.
    pub versions: Mutex<BTreeMap<(String, String), Vec<u8>>>,
    /// The store refuses the read of a named version (S3 `AccessDenied`), which the adapter answers like a version that is
    /// gone.
    pub version_denied: AtomicBool,
    /// Every store, blob and execution call, by name and its main arguments.
    pub calls: Mutex<Vec<String>>,
    pub idem: Mutex<BTreeMap<String, IdempotencyItem>>,
    pub started: Mutex<Vec<String>>,
    /// Issue 1145: the hold executions started, by name and input.
    pub held: Mutex<Vec<(String, Value)>>,
    /// The tail read sleeps this long (a slow table).
    pub tail_sleep: Mutex<Duration>,
    pub index_read_down: AtomicBool,
    /// Issue 1548: DynamoDB refuses every read of the index for now.
    pub index_read_refused: AtomicBool,
    pub index_write_down: AtomicBool,
    /// Another writer completed every item first: `put_run_index` finds it whole.
    pub index_races: AtomicBool,
    pub control_read_down: AtomicBool,
    pub objects_down: AtomicBool,
    pub presign_down: AtomicBool,
    /// The listing and the read of the one key named here fail like a store that does not answer; every other key works.
    pub key_down: Mutex<Option<String>>,
    /// The role may not list the bucket (no `s3:ListBucket`): S3 answers a GET of an absent key 403 AccessDenied, not 404, and the S3 adapter
    /// maps that to `Unavailable`. A listing by `exists` (granted for one key pattern) still answers.
    pub no_list_permission: AtomicBool,
    /// Reads of the keys named here fail in a way that may pass on a retry (a fault of the store, a timeout, a throttle); the text is
    /// what the store said. Every other key answers as usual.
    pub read_faults: Mutex<BTreeMap<String, String>>,
    /// Writers that land between a tag edit's read and its write: each `put_run_tags` takes the oldest first, applies it to the
    /// item (its own condition must hold, or the fake panics: a hook that lost its own race is a test mistake) and only then judges the
    /// edit's write.
    pub tag_gap: Mutex<VecDeque<UpdateSpec>>,
    /// Every `UpdateSpec` `put_run_tags` received, as sent, with the owner it was sent for and the run.
    pub tag_writes: Mutex<Vec<(String, String, UpdateSpec)>>,
    /// Issue 569: the synonym items by (owner ARN, tag), each with its four phrases.
    pub synonyms: Mutex<BTreeMap<(String, String), Vec<String>>>,
    /// Issue 569: the items one page of `list_tag_synonyms` holds; 0 is all of them (one page).
    pub synonym_page: AtomicUsize,
    /// Issue 569: the stage names the run-session function, so a tag edit asks for synonyms (`Execution::request_tag_synonyms`).
    pub synonym_dispatch_on: AtomicBool,
    /// Issue 569: the run ids of every synonym request sent, one list per request.
    pub synonym_dispatches: Mutex<Vec<Vec<String>>>,
    /// Issue 569: the synonym request fails with this error (after it is recorded).
    pub synonym_dispatch_fails: Mutex<Option<StoreError>>,
    /// The tag state read and the tag write fail like a throttled table.
    pub tag_read_down: AtomicBool,
    pub tag_write_down: AtomicBool,
    /// The tag write fails for the one run named here and works for every other.
    pub tag_write_fail_run: Mutex<Option<String>>,
    /// The tag write is applied and then reports a lost race, as an SDK retry of an acknowledged write would (the retry meets its own
    /// revision bump).
    pub tag_ack_lost_as_conflict: AtomicBool,
    /// Tag attributes the item holds in a form the reader cannot take, by run id (what the adapter finds in the raw item).
    pub tag_unreadable: Mutex<BTreeMap<String, Vec<String>>>,
    /// Tag-state reads in flight now, and the most there ever were at once.
    pub tag_reading: AtomicUsize,
    pub tag_reading_max: AtomicUsize,
    /// The stage has an Instances worker runtime: what `Execution::instances_available` answers.
    pub instances: AtomicBool,
    /// The Instances lookup fails like a throttled parameter read.
    pub instances_down: AtomicBool,
    /// The stage's deploy lock: what `Execution::deploy_lock` answers. `None` is a stage without the parameter.
    pub deploy_lock: Mutex<Option<Result<control_api::handler::DeployLock, StoreError>>>,
    /// The read of the deploy lock never answers.
    pub lock_hangs: AtomicBool,
    /// The end of the stage's queue of starts that wait for an update (`Store::queue_for_update`).
    pub update_tail: Mutex<Option<String>>,
    /// The queue write is refused like a role without the grant.
    pub queue_refused: AtomicBool,
    /// The queue write fails like a throttled write.
    pub queue_unavailable: AtomicBool,
    /// The repository allowlist by target (issue 1164: a start for a `cc:` repository reads its entry).
    pub allow: Mutex<BTreeMap<String, RepoAllowItem>>,
    /// Allowlist reads fail like a throttled table.
    pub allow_down: AtomicBool,
    /// Issue 1212: what `Execution::tpm_quota` answers, by quota code. `None` (the default) is a stage that reads no quota, and a code the map does not name is
    /// not asked either: the start logs nothing about it and the model list leaves the member out.
    pub quotas: Mutex<Option<BTreeMap<String, control_api::quota::QuotaRead>>>,
    /// Issue 1212: every quota read that was asked, as (Region, code), in order.
    pub quota_reads: Mutex<Vec<(String, String)>>,
    /// Issue 1212: a quota read never answers.
    pub quota_hangs: AtomicBool,
    /// Issue 1283: what `Execution::tpm_use` answers, by model id. `None` (the default) reads no metric: the list leaves the member out.
    pub tpm_use: Mutex<Option<BTreeMap<String, control_api::quota::QuotaRead>>>,
    /// Issue 1283: a metric read (`Execution::tpm_use`) or an account quota read never answers; the quota read of issue 1212 answers.
    pub use_hangs: AtomicBool,
    /// Issue 1283: what `Execution::account_quota` answers, by quota code. `None` (the default) reads no account quota.
    pub account_quotas: Mutex<Option<BTreeMap<String, control_api::quota::QuotaRead>>>,
    /// Review of issue 1283: what `Execution::account_quota_of` answers, with the unit and the period, by quota code. `None` (the default) answers
    /// from `account_quotas`, with no unit and no period.
    pub account_quotas_of: Mutex<Option<BTreeMap<String, control_api::quota::AccountQuota>>>,
    /// Review of issue 1283: `list_runs` hands back the runs of every owner, as a store whose partition read went wrong would.
    pub list_any_owner: AtomicBool,
    /// Issue 1283: what `Execution::sessions_in_use` answers. `None` (the default) counts nothing.
    pub sessions: Mutex<Option<control_api::quota::QuotaRead>>,
    /// Issue 1262: the decision items by run (`RUN#<run>` / `DECISIONS#direct`).
    pub decisions: Mutex<BTreeMap<String, harness_protocol::decisions::DecisionsItem>>,
    /// Issue 1262: the reads of a decision item fail for this run.
    pub decisions_down_for: Mutex<Option<String>>,
    /// Issue 1536: the read of this run's decision item takes this long; every other run answers at once.
    pub decisions_slow_for: Mutex<Option<(String, Duration)>>,
    /// Issue 21: the Turn items of the runs (`TURN#<agent>#<n>`), which `run_usage` answers with the run's Agent items. Empty by
    /// default: a run then has no usage and no cost, as before.
    pub turns: Mutex<Vec<harness_protocol::store::TurnItem>>,
    /// Issue 21: the usage read (`run_usage`) of this run fails like a throttled table.
    pub usage_down_for: Mutex<Option<String>>,
    /// Review of issue 21: every usage read sleeps this long (a slow table).
    pub usage_sleep: Mutex<Duration>,
    /// Review of issue 21: the usage read of this one run sleeps 40 s; every other run answers at once.
    pub usage_slow_for: Mutex<Option<String>>,
    /// Review of issue 1325: the messages of a run as the ledger lists them (`message_list`), by run id. A run not named here has no
    /// ledger, as before.
    pub message_pages: Mutex<BTreeMap<String, harness_protocol::messages::MessagesPage>>,
    /// Issue 1336: the branches of each `cc:` repository, by name, that `Execution::base_exists` answers for (the repo-gateway's read);
    /// a repository not named here holds `main` only. Every call is logged as `base_exists <name> <baseRef>`.
    pub branches: Mutex<BTreeMap<String, Vec<String>>>,
    /// Issue 1336: the read of the base fails like a gateway that could not be invoked.
    pub base_read_down: AtomicBool,
    /// Issue 1396: the stage's controller roles (`Deps::controllers`); none by default.
    pub controllers: Mutex<Vec<String>>,
    /// Issue 1396: the message ledger of the world, the real ledger over the in-memory table, for the message routes of a run. Off (the
    /// default), `message_list` answers from `message_pages` as before and the other message calls report no ledger.
    pub ledger_on: AtomicBool,
    pub msgs: message_ledger::mem::MemTable,
    /// Issue 1396: the scans of GSI1 (`Store::scan_runs`) the world answered.
    pub scans: AtomicUsize,
    /// Issue 763: the rows of the risk decisions by (run, sort key): the history rows `RISKDEC#...` and the pointers `RISKID#...`, as the
    /// table holds them.
    pub risk_rows:
        Mutex<BTreeMap<(String, String), harness_protocol::risk_decision::RiskDecisionItem>>,
    /// Issue 763: the risk decision reads of this run fail like a throttled table.
    pub risk_down_for: Mutex<Option<String>>,
    /// Issue 1548: every read of a run's risk decisions takes this long.
    pub risk_sleep: Mutex<Duration>,
    /// Issue 763: the store keeps no risk decisions (the trait's defaults: the record answers 501).
    pub risk_not_set_up: AtomicBool,
    /// Issue 763: a Query page of the risk decisions holds at most this many rows and then has a next key (0: no bound).
    pub risk_page: AtomicUsize,
    /// Issue 309: what `events_page` answers instead of the default (a page cut by a SEQ gap, its cursor and its log line). `None` (the
    /// default) reads `events` as the trait's default does.
    pub events_page: Mutex<Option<control_api::handler::EventsPage>>,
}

impl World {
    pub fn new() -> World {
        World::default()
    }
    /// The entry `ham-admin repos allow <target>` writes.
    pub fn allow(&self, target: &str) {
        let item = RepoAllowItem {
            target: target.parse().unwrap(),
            added_by: ME.into(),
            added_at: "2026-12-05T19:37:43Z".into(),
        };
        self.allow.lock().unwrap().insert(target.into(), item);
    }
    pub fn log(&self, line: impl Into<String>) {
        self.calls.lock().unwrap().push(line.into());
    }
    pub fn count(&self, prefix: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with(prefix))
            .count()
    }
    pub fn add_run(&self, run: RunItem) {
        self.runs.lock().unwrap().insert(run.run_id.clone(), run);
    }
    /// Issue 569: the synonym item of `tag` in the partition of `owner`, as a fill of run-session left it.
    pub fn add_synonyms(&self, owner: &str, tag: &str, phrases: &[&str]) {
        self.synonyms.lock().unwrap().insert(
            (owner.to_string(), tag.to_string()),
            phrases.iter().map(|p| (*p).to_string()).collect(),
        );
    }
    /// Issue 569: one page of the synonym read holds `n` items.
    pub fn set_synonym_page_size(&self, n: usize) {
        self.synonym_page.store(n, Ordering::SeqCst);
    }
    /// Issue 569: the stage names the run-session function.
    pub fn enable_synonym_dispatch(&self) {
        self.synonym_dispatch_on.store(true, Ordering::SeqCst);
    }
    /// Issue 569: the synonym request fails with `e`.
    pub fn fail_synonym_dispatch(&self, e: StoreError) {
        *self.synonym_dispatch_fails.lock().unwrap() = Some(e);
    }
    /// Issue 569: the run ids of every synonym request sent.
    pub fn synonym_dispatches(&self) -> Vec<Vec<String>> {
        self.synonym_dispatches.lock().unwrap().clone()
    }
    pub fn add_events(&self, events: impl IntoIterator<Item = Envelope>) {
        self.events.lock().unwrap().extend(events);
    }
    /// An object written long ago.
    pub fn put_object(&self, key: &str, bytes: Vec<u8>) {
        self.objects.lock().unwrap().insert(key.into(), bytes);
        self.modified.lock().unwrap().remove(key);
    }
    /// A version of `key` that the bucket still holds after a newer object replaced it.
    pub fn put_version(&self, key: &str, version_id: &str, bytes: Vec<u8>) {
        self.versions
            .lock()
            .unwrap()
            .insert((key.into(), version_id.into()), bytes);
    }
    pub fn put_object_at(&self, key: &str, bytes: Vec<u8>, modified: &str) {
        self.objects.lock().unwrap().insert(key.into(), bytes);
        self.modified
            .lock()
            .unwrap()
            .insert(key.into(), modified.into());
    }
    pub fn add_index(&self, owner: &str, item: RunIndexItem) {
        let sk = search_sk(&item.created_at, &item.run_id);
        self.index.lock().unwrap().insert((owner.into(), sk), item);
    }
    pub fn indexed(&self, owner: &str) -> Vec<RunIndexItem> {
        self.index
            .lock()
            .unwrap()
            .iter()
            .filter(|((o, _), _)| o == owner)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

pub fn deps(w: &World) -> Deps<&World, &World, &World> {
    Deps {
        store: w,
        blobs: w,
        execution: w,
        account: "700000000011".into(),
        operators: vec![],
        controllers: w.controllers.lock().unwrap().clone(),
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    }
}

pub fn request(
    caller: &str,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: &str,
) -> V1Request {
    V1Request {
        method: method.into(),
        path: path.into(),
        caller_arn: Some(caller.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: query
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        body: body.into(),
    }
}

pub async fn get(w: &World, caller: &str, path: &str, query: &[(&str, &str)]) -> (u16, Value) {
    let out = control_api::handler::handle(request(caller, "GET", path, query, ""), &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

pub async fn get_logged(
    w: &World,
    caller: &str,
    path: &str,
    query: &[(&str, &str)],
) -> (u16, Value, Vec<String>) {
    let (out, logs) =
        control_api::handler::handle_logged(request(caller, "GET", path, query, ""), &deps(w))
            .await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

pub async fn post(
    w: &World,
    caller: &str,
    path: &str,
    query: &[(&str, &str)],
    body: &str,
) -> (u16, Value, Vec<String>) {
    let (out, logs) =
        control_api::handler::handle_logged(request(caller, "POST", path, query, body), &deps(w))
            .await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

fn unavailable(what: &str) -> StoreError {
    StoreError::Unavailable(format!("{what} throttled"))
}

impl Store for &World {
    async fn claim_idempotency(&self, c: &IdempotencyItem) -> Result<IdempotencyItem, StoreError> {
        self.log("claim_idempotency");
        let key = format!("{}#{}", c.principal_arn, c.idempotency_key);
        Ok(self
            .idem
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| c.clone())
            .clone())
    }
    async fn create_run(
        &self,
        run: &RunItem,
        goal: &GoalItem,
        created: &Envelope,
    ) -> Result<(), StoreError> {
        self.log("create_run");
        let mut runs = self.runs.lock().unwrap();
        if runs.contains_key(&run.run_id) {
            return Err(StoreError::Conflict);
        }
        runs.insert(run.run_id.clone(), run.clone());
        self.goals
            .lock()
            .unwrap()
            .insert(run.run_id.clone(), goal.clone());
        self.events.lock().unwrap().push(created.clone());
        Ok(())
    }
    async fn get_run(&self, run_id: &str) -> Result<Option<RunItem>, StoreError> {
        Ok(self.runs.lock().unwrap().get(run_id).cloned())
    }
    async fn queue_for_update(&self, run_id: &str) -> Result<Option<String>, StoreError> {
        self.log(format!("queue_for_update {run_id}"));
        if self.queue_refused.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::NotSetUp("AccessDeniedException".into()));
        }
        if self
            .queue_unavailable
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StoreError::Unavailable("ThrottlingException".into()));
        }
        Ok(self.update_tail.lock().unwrap().replace(run_id.to_string()))
    }
    /// Issue 1245: the conditional `UpdateItem` of `DynamoStore::record_watch_ack` on the one attribute: `list_append` while the session
    /// matches, the id is not in the list and the list holds fewer than 256; a failed condition is answered from a consistent read.
    async fn record_watch_ack(
        &self,
        run_id: &str,
        session: &str,
        transition_id: &str,
    ) -> Result<control_api::watch_ack::AckWrite, StoreError> {
        use control_api::watch_ack::AckWrite;
        self.log(format!("record_watch_ack {run_id} {transition_id}"));
        let mut runs = self.runs.lock().unwrap();
        let Some(run) = runs.get_mut(run_id) else {
            return Ok(AckWrite::NotWatched);
        };
        if run.watch_session.as_deref() != Some(session) {
            return Ok(AckWrite::NotWatched);
        }
        if run.watch_acks.iter().any(|a| a == transition_id) {
            return Ok(AckWrite::Known(run.watch_acks.clone()));
        }
        if run.watch_acks.len() >= harness_protocol::session_watch::MAX_WATCH_ACKS {
            return Ok(AckWrite::Full);
        }
        run.watch_acks.push(transition_id.to_string());
        Ok(AckWrite::Recorded(run.watch_acks.clone()))
    }
    async fn get_root_goal(&self, run_id: &str) -> Result<Option<GoalItem>, StoreError> {
        self.log(format!("get_root_goal {run_id}"));
        Ok(self.goals.lock().unwrap().get(run_id).cloned())
    }
    /// GSI1: the owner's Run items newest first, `PAGE` per call, the token bound to the caller.
    async fn decisions_of(
        &self,
        run_id: &str,
    ) -> Result<Option<harness_protocol::decisions::DecisionsItem>, StoreError> {
        self.log(format!("decisions_of {run_id}"));
        let slow = self.decisions_slow_for.lock().unwrap().clone();
        if let Some((_, nap)) = slow.filter(|(run, _)| run == run_id) {
            tokio::time::sleep(nap).await;
        }
        if self.decisions_down_for.lock().unwrap().as_deref() == Some(run_id) {
            return Err(unavailable("decisions read"));
        }
        Ok(self.decisions.lock().unwrap().get(run_id).cloned())
    }
    /// Issue 763: the transaction of `DynamoStore::put_risk_decision`: the history row and the pointer, the pointer under
    /// `attribute_not_exists(PK)`; a pointer that is there writes nothing and answers the stored decision.
    async fn put_risk_decision(
        &self,
        run_id: &str,
        item: &harness_protocol::risk_decision::RiskDecisionItem,
    ) -> Result<control_api::handler::RiskDecisionWrite, StoreError> {
        use control_api::handler::RiskDecisionWrite;
        use harness_protocol::store::Keyed;
        self.log(format!("put_risk_decision {run_id} {}", item.decision_id));
        if self.risk_not_set_up.load(Ordering::SeqCst) {
            return Err(StoreError::NotSetUp("AccessDeniedException".into()));
        }
        let mut rows = self.risk_rows.lock().unwrap();
        let pointer = (run_id.to_string(), item.pointer_key().sk);
        if let Some(stored) = rows.get(&pointer) {
            return Ok(RiskDecisionWrite::Exists(Box::new(stored.clone())));
        }
        rows.insert(pointer, item.clone());
        rows.insert((run_id.to_string(), item.key().sk), item.clone());
        Ok(RiskDecisionWrite::Recorded)
    }
    /// Issue 763: the consistent read of the pointer `RISKID#<decisionId>`.
    async fn risk_decision_by_id(
        &self,
        run_id: &str,
        decision_id: &str,
    ) -> Result<Option<harness_protocol::risk_decision::RiskDecisionItem>, StoreError> {
        self.log(format!("risk_decision_by_id {run_id} {decision_id}"));
        if self.risk_down_for.lock().unwrap().as_deref() == Some(run_id) {
            return Err(unavailable("risk decision read"));
        }
        let sk = harness_protocol::store::keys::risk_decision_id_sk(decision_id);
        Ok(self
            .risk_rows
            .lock()
            .unwrap()
            .get(&(run_id.to_string(), sk))
            .cloned())
    }
    /// Issue 763: the Query of `begins_with(SK, "RISKDEC#")` newest first, at most `limit` rows (DynamoDB refuses a `Limit` below 1) and
    /// at most `risk_page` rows to a page.
    async fn risk_decisions(
        &self,
        run_id: &str,
        limit: Option<i32>,
    ) -> Result<(Vec<harness_protocol::risk_decision::RiskDecisionItem>, bool), StoreError> {
        self.log(format!("risk_decisions {run_id} {limit:?}"));
        let nap = *self.risk_sleep.lock().unwrap();
        if !nap.is_zero() {
            tokio::time::sleep(nap).await;
        }
        assert!(
            limit.is_none_or(|l| l >= 1),
            "a Query needs a Limit of at least 1"
        );
        if self.risk_down_for.lock().unwrap().as_deref() == Some(run_id) {
            return Err(unavailable("risk decision read"));
        }
        let prefix = harness_protocol::store::keys::RISK_DECISION_PREFIX;
        let all: Vec<_> = self
            .risk_rows
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|((r, sk), _)| r == run_id && sk.starts_with(prefix))
            .map(|(_, i)| i.clone())
            .collect();
        let page = self.risk_page.load(Ordering::SeqCst);
        let cap = limit
            .map(|l| usize::try_from(l).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX)
            .min(if page == 0 { usize::MAX } else { page });
        let more = all.len() > cap;
        Ok((all.into_iter().take(cap).collect(), more))
    }
    async fn message_list(
        &self,
        run_id: &str,
    ) -> Result<harness_protocol::messages::MessagesPage, message_ledger::LedgerError> {
        if self.ledger_on.load(Ordering::SeqCst) {
            return message_ledger::Ledger::new(self.msgs.clone())
                .list(run_id)
                .await;
        }
        match self.message_pages.lock().unwrap().get(run_id) {
            Some(p) => Ok(p.clone()),
            None => Err(message_ledger::LedgerError::Unavailable(
                "this store keeps no messages".into(),
            )),
        }
    }
    async fn list_runs(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        self.log("list_runs");
        let mut rows: Vec<RunItem> = self
            .runs
            .lock()
            .unwrap()
            .values()
            .filter(|r| {
                self.list_any_owner.load(Ordering::SeqCst) || r.owner_principal_arn == owner
            })
            .cloned()
            .collect();
        rows.sort_by(|a, b| (&b.created_at, &b.run_id).cmp(&(&a.created_at, &a.run_id)));
        let start = match next {
            None => 0,
            Some(t) => {
                let (o, n) = t.rsplit_once('|').ok_or(StoreError::BadCursor)?;
                if o != owner {
                    return Err(StoreError::BadCursor);
                }
                n.parse::<usize>().map_err(|_| StoreError::BadCursor)?
            }
        };
        let page: Vec<RunItem> = rows.iter().skip(start).take(PAGE).cloned().collect();
        let end = start + page.len();
        let token = (end < rows.len()).then(|| format!("{owner}|{end}"));
        Ok((page, token))
    }
    fn runs_after(&self, run: &RunItem) -> Option<String> {
        let key = |r: &RunItem| (r.created_at.clone(), r.run_id.clone());
        let runs = self.runs.lock().unwrap();
        let owner = &run.owner_principal_arn;
        let mine = runs.values().filter(|r| r.owner_principal_arn == *owner);
        Some(format!(
            "{owner}|{}",
            mine.filter(|r| key(r) >= key(run)).count()
        ))
    }
    /// Issue 1396 (as issue 1361): one Scan of GSI1, `PAGE` Run items of every owner in the index's own order (by owner, not by time),
    /// with a token bound to the caller it was issued to.
    async fn scan_runs(
        &self,
        caller: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        self.log("scan_runs");
        self.scans.fetch_add(1, Ordering::SeqCst);
        let mut all: Vec<RunItem> = self.runs.lock().unwrap().values().cloned().collect();
        all.sort_by(|a, b| {
            (&a.owner_principal_arn, &a.run_id).cmp(&(&b.owner_principal_arn, &b.run_id))
        });
        let start = match next {
            None => 0,
            Some(t) => {
                let (who, at) = t.rsplit_once('|').ok_or(StoreError::BadCursor)?;
                if who != caller {
                    return Err(StoreError::BadCursor);
                }
                at.parse::<usize>().map_err(|_| StoreError::BadCursor)?
            }
        };
        let page: Vec<RunItem> = all.iter().skip(start).take(PAGE).cloned().collect();
        let end = start + page.len();
        Ok((page, (end < all.len()).then(|| format!("{caller}|{end}"))))
    }
    /// As the table records it: `cancelRequestedAt` and the event in one write, only while the run is `active` and has no record.
    async fn record_cancel(
        &self,
        run_id: &str,
        at: &str,
        event: &Envelope,
    ) -> Result<control_api::handler::CancelWrite, StoreError> {
        use control_api::handler::CancelWrite;
        self.log(format!("record_cancel {run_id}"));
        let mut runs = self.runs.lock().unwrap();
        let Some(run) = runs.get_mut(run_id) else {
            return Ok(CancelWrite::NotActive);
        };
        if run.status != harness_protocol::goal::GoalStatus::Active {
            return Ok(CancelWrite::NotActive);
        }
        if let Some(first) = &run.cancel_requested_at {
            return Ok(CancelWrite::Already(first.clone()));
        }
        run.cancel_requested_at = Some(at.to_string());
        self.events.lock().unwrap().push(event.clone());
        Ok(CancelWrite::Recorded)
    }
    async fn message_admit(
        &self,
        run_id: &str,
        principal: &str,
        req: &harness_protocol::messages::SendMessageRequest,
    ) -> Result<message_ledger::Admitted, message_ledger::LedgerError> {
        self.log(format!("message_admit {run_id}"));
        if !self.ledger_on.load(Ordering::SeqCst) {
            return Err(message_ledger::LedgerError::Unavailable("no ledger".into()));
        }
        message_ledger::Ledger::new(self.msgs.clone())
            .admit(run_id, principal, req)
            .await
    }
    async fn message_get(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::MessageView>, message_ledger::LedgerError> {
        if !self.ledger_on.load(Ordering::SeqCst) {
            return Err(message_ledger::LedgerError::Unavailable("no ledger".into()));
        }
        message_ledger::Ledger::new(self.msgs.clone())
            .get_message(run_id, message_id)
            .await
    }
    async fn message_withdraw(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<harness_protocol::messages::MessageView, message_ledger::LedgerError> {
        if !self.ledger_on.load(Ordering::SeqCst) {
            return Err(message_ledger::LedgerError::Unavailable("no ledger".into()));
        }
        message_ledger::Ledger::new(self.msgs.clone())
            .withdraw(run_id, message_id)
            .await
    }
    async fn message_close(
        &self,
        run_id: &str,
        reason: message_ledger::CloseReason,
    ) -> Result<message_ledger::Closed, message_ledger::LedgerError> {
        if !self.ledger_on.load(Ordering::SeqCst) {
            return Ok(message_ledger::Closed::default());
        }
        message_ledger::Ledger::new(self.msgs.clone())
            .close(run_id, reason)
            .await
    }
    async fn events(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.log(format!("events {run_id} {shard}"));
        let mut out = self.shard_events(run_id, shard);
        out.retain(|e| after.is_none_or(|a| e.event_id.as_str() > a));
        out.truncate(limit);
        Ok(out)
    }
    async fn events_page(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> Result<control_api::handler::EventsPage, StoreError> {
        if let Some(page) = self.events_page.lock().unwrap().clone() {
            self.log(format!("events_page {run_id} {shard}"));
            return Ok(page);
        }
        let events = self.events(run_id, shard, after, limit).await?;
        let next_after = events
            .last()
            .map(|e| e.event_id.clone())
            .or_else(|| after.map(str::to_string));
        Ok(control_api::handler::EventsPage {
            events,
            next_after,
            logs: Vec::new(),
        })
    }
    /// One event by its exact key (DynamoDB `GetItem`): the run, the shard and the event id.
    async fn get_event(
        &self,
        run_id: &str,
        shard: u8,
        event_id: &str,
    ) -> Result<Option<Envelope>, StoreError> {
        self.log(format!("get_event {run_id} {shard} {event_id}"));
        Ok(self
            .shard_events(run_id, shard)
            .into_iter()
            .find(|e| e.event_id == event_id))
    }
    async fn list_artifacts(&self, _: &str) -> Result<Vec<ArtifactItem>, StoreError> {
        Ok(vec![])
    }
    async fn get_artifact(&self, _: &str, _: &str) -> Result<Option<ArtifactItem>, StoreError> {
        Ok(None)
    }
    /// The Agent items and the Turn items of the run, as the real adapter answers them (a store without Turn items answers none).
    async fn run_usage(&self, run_id: &str) -> Result<RunUsage, StoreError> {
        self.log(format!("run_usage {run_id}"));
        let nap = *self.usage_sleep.lock().unwrap();
        if !nap.is_zero() {
            tokio::time::sleep(nap).await;
        }
        if self.usage_slow_for.lock().unwrap().as_deref() == Some(run_id) {
            tokio::time::sleep(Duration::from_secs(40)).await;
        }
        if self.usage_down_for.lock().unwrap().as_deref() == Some(run_id) {
            return Err(unavailable("usage read"));
        }
        Ok(RunUsage {
            agents: self
                .agents
                .lock()
                .unwrap()
                .iter()
                .filter(|a| a.run_id == run_id)
                .cloned()
                .collect(),
            turns: self
                .turns
                .lock()
                .unwrap()
                .iter()
                .filter(|t| t.run_id == run_id)
                .cloned()
                .collect(),
            answered: Default::default(),
        })
    }
    async fn repo_allow_list(&self) -> Result<Vec<RepoAllowItem>, StoreError> {
        self.log("repo_allow_list");
        if self.allow_down.load(Ordering::SeqCst) {
            return Err(unavailable("allowlist read"));
        }
        Ok(self.allow.lock().unwrap().values().cloned().collect())
    }
    /// The item under the target's key, as the DynamoDB store's `GetItem` reads it: whatever target the stored item names.
    async fn repo_allow_get(
        &self,
        target: &harness_protocol::target::RepoTarget,
    ) -> Result<Option<RepoAllowItem>, StoreError> {
        self.log(format!("repo_allow_get {target}"));
        if self.allow_down.load(Ordering::SeqCst) {
            return Err(unavailable("allowlist read"));
        }
        Ok(self.allow.lock().unwrap().get(&target.to_string()).cloned())
    }
    /// Issue 1184: the write of `ham-admin repos allow`, keyed by the target as [`World::allow`] and `repo_allow_get` are, so a test can run the
    /// command a refusal names and then the same start on one world.
    async fn repo_allow_put(&self, item: &RepoAllowItem) -> Result<(), StoreError> {
        self.log(format!("repo_allow_put {}", item.target));
        if self.allow_down.load(Ordering::SeqCst) {
            return Err(unavailable("allowlist write"));
        }
        self.allow
            .lock()
            .unwrap()
            .insert(item.target.to_string(), item.clone());
        Ok(())
    }
    async fn list_agents(&self, run_id: &str) -> Result<Vec<AgentItem>, StoreError> {
        self.log(format!("list_agents {run_id}"));
        Ok(self
            .agents
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.run_id == run_id)
            .cloned()
            .collect())
    }
    /// Row R43: the write of a cancel that clears a run (`Store::update_run`): each item at its stored version plus one, else `Conflict`.
    async fn update_run(
        &self,
        run: &RunItem,
        goal: Option<&GoalItem>,
        event: Option<&Envelope>,
    ) -> Result<(), StoreError> {
        self.log(format!("update_run {}", run.run_id));
        let mut runs = self.runs.lock().unwrap();
        let stored = runs.get(&run.run_id).ok_or(StoreError::Conflict)?;
        if stored.version + 1 != run.version {
            return Err(StoreError::Conflict);
        }
        let mut goals = self.goals.lock().unwrap();
        if let Some(g) = goal {
            let now = goals.get(&g.run_id).ok_or(StoreError::Conflict)?;
            if now.version + 1 != g.version {
                return Err(StoreError::Conflict);
            }
            goals.insert(g.run_id.clone(), g.clone());
        }
        runs.insert(run.run_id.clone(), run.clone());
        if let Some(e) = event {
            self.events.lock().unwrap().push(e.clone());
        }
        Ok(())
    }
    async fn put_control(&self, c: &ControlItem) -> Result<(), StoreError> {
        self.controls.lock().unwrap().push(c.clone());
        Ok(())
    }
    async fn get_control(
        &self,
        run_id: &str,
        agent_id: &str,
        control_id: &str,
    ) -> Result<Option<ControlItem>, StoreError> {
        self.log(format!("get_control {control_id}"));
        if self.control_read_down.load(Ordering::SeqCst) {
            return Err(unavailable("control read"));
        }
        Ok(self
            .controls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.run_id == run_id && c.agent_id == agent_id && c.control_id == control_id)
            .cloned())
    }
    /// A Query of `SK BETWEEN CTRL#<agent>#<oldest> AND CTRL#<agent>#<newest>` on the run partition (consistent read): at most `limit`
    /// controls in id order and whether more were in the window.
    async fn list_controls(
        &self,
        run_id: &str,
        agent_id: &str,
        oldest: &str,
        newest: &str,
        limit: usize,
    ) -> Result<(Vec<ControlItem>, bool), StoreError> {
        self.log(format!("list_controls {run_id} {oldest} {newest}"));
        assert!(limit >= 1, "Query Limit must be at least 1");
        // DynamoDB BETWEEN: the lower bound may not be above the upper one.
        assert!(
            oldest <= newest,
            "BETWEEN needs lower <= upper: {oldest} {newest}"
        );
        if self.control_read_down.load(Ordering::SeqCst) {
            return Err(unavailable("control read"));
        }
        let mut all: Vec<ControlItem> = self
            .controls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.run_id == run_id && c.agent_id == agent_id)
            .filter(|c| c.control_id.as_str() >= oldest && c.control_id.as_str() <= newest)
            .cloned()
            .collect();
        all.sort_by(|a, b| a.control_id.cmp(&b.control_id));
        let more = all.len() > limit;
        all.truncate(limit);
        Ok((all, more))
    }
    async fn latest_events(
        &self,
        run_id: &str,
        shard: u8,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.log(format!("latest_events {run_id}"));
        let nap = *self.tail_sleep.lock().unwrap();
        if !nap.is_zero() {
            tokio::time::sleep(nap).await;
        }
        let mut all = self.shard_events(run_id, shard);
        let skip = all.len().saturating_sub(limit);
        Ok(all.split_off(skip))
    }
    async fn events_before(
        &self,
        run_id: &str,
        shard: u8,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.log(format!(
            "events_before {run_id} {shard} {}",
            before.unwrap_or("-")
        ));
        // DynamoDB Query: Limit must be at least 1.
        assert!(limit >= 1, "Query Limit must be at least 1");
        let mut all = self.shard_events(run_id, shard);
        all.retain(|e| before.is_none_or(|b| e.event_id.as_str() < b));
        let skip = all.len().saturating_sub(limit);
        Ok(all.split_off(skip))
    }
    async fn run_index_between(
        &self,
        owner: &str,
        oldest: &str,
        newest: &str,
    ) -> Result<Vec<RunIndexItem>, StoreError> {
        self.log(format!("run_index_between {oldest} {newest}"));
        // DynamoDB BETWEEN: the lower bound may not be above the upper one.
        assert!(
            oldest <= newest,
            "BETWEEN needs lower <= upper: {oldest} {newest}"
        );
        if self.index_read_down.load(Ordering::SeqCst) {
            return Err(unavailable("index read"));
        }
        if self.index_read_refused.load(Ordering::SeqCst) {
            let why = aws_error_text::asked_to_slow_down("DynamoDB");
            return Err(StoreError::Unavailable(why));
        }
        let lo = format!("SRCH#{oldest}");
        let hi = format!("SRCH#{newest}#~");
        Ok(self
            .index
            .lock()
            .unwrap()
            .iter()
            .filter(|((o, sk), _)| {
                o == owner && sk.as_str() >= lo.as_str() && sk.as_str() <= hi.as_str()
            })
            .map(|(_, v)| v.clone())
            .collect())
    }
    /// `UpdateItem ... SET f = if_not_exists(f, :v)` for each start field: a field already there is kept. `true` when the item was
    /// absent or lacked its prompt head (a run's end wrote it first), `false` when it was complete.
    async fn put_run_index(&self, owner: &str, item: &RunIndexItem) -> Result<bool, StoreError> {
        self.log(format!("put_run_index {}", item.run_id));
        if self.index_write_down.load(Ordering::SeqCst) {
            return Err(unavailable("index write"));
        }
        if self.index_races.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let key = (owner.to_string(), search_sk(&item.created_at, &item.run_id));
        let mut g = self.index.lock().unwrap();
        match g.get_mut(&key) {
            None => {
                g.insert(key, item.clone());
                Ok(true)
            }
            Some(old) if old.is_partial() => {
                old.prompt_head = item.prompt_head.clone();
                old.prompt_truncated = item.prompt_truncated;
                old.repository = item.repository.clone();
                if old.model.is_none() {
                    old.model = item.model.clone();
                }
                if old.external_ref.is_none() {
                    old.external_ref = item.external_ref.clone();
                }
                Ok(true)
            }
            Some(_) => Ok(false),
        }
    }
    /// A consistent `GetItem` of the search item that projects what an edit needs and nothing else: the ids, the repository, the three
    /// lists an edit replaces or reads and the revision. The fake narrows the stored item the same way, so a route that reads another
    /// attribute sees its default.
    async fn get_run_tag_state(
        &self,
        owner: &str,
        run: &harness_protocol::store::RunItem,
    ) -> Result<Option<TagRead>, StoreError> {
        self.log(format!("get_run_tag_state {}", run.run_id));
        let now = self.tag_reading.fetch_add(1, Ordering::SeqCst) + 1;
        self.tag_reading_max.fetch_max(now, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.tag_reading.fetch_sub(1, Ordering::SeqCst);
        if self.tag_read_down.load(Ordering::SeqCst) {
            return Err(unavailable("tag read"));
        }
        let key = (owner.to_string(), search_sk(&run.created_at, &run.run_id));
        let unreadable = self
            .tag_unreadable
            .lock()
            .unwrap()
            .get(&run.run_id)
            .cloned()
            .unwrap_or_default();
        Ok(self.index.lock().unwrap().get(&key).map(|i| TagRead {
            item: RunIndexItem {
                run_id: i.run_id.clone(),
                created_at: i.created_at.clone(),
                repository: i.repository.clone(),
                run_tags: i.run_tags.clone(),
                run_tags_user: i.run_tags_user.clone(),
                run_tags_off: i.run_tags_off.clone(),
                run_tags_rev: i.run_tags_rev,
                ..RunIndexItem::default()
            },
            unreadable,
        }))
    }
    /// Issue 569: one page of the caller's synonym items, the spec of the route checked against what DynamoDB refuses. The token is the
    /// adapter's: bound to the caller and to the `TSYN#` prefix, and refused otherwise.
    async fn list_tag_synonyms(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> Result<control_api::tag_synonyms::SynonymPage, StoreError> {
        self.log("list_tag_synonyms");
        let spec = ham_core::runtag::dynamo::synonyms_query(&owner_pk(owner));
        if let Some(reason) = expr_rejects(&spec) {
            panic!("DynamoDB would refuse this Query: {reason}\n{spec:?}");
        }
        let after = match next {
            None => None,
            Some(token) => Some(control_api::tag_synonyms::decode_token(owner, token)?),
        };
        let all: Vec<(String, String, Vec<String>)> = self
            .synonyms
            .lock()
            .unwrap()
            .iter()
            .filter(|((o, _), _)| o == owner)
            .map(|((_, tag), syn)| {
                (
                    ham_core::runtag::dynamo::synonyms_sk(tag),
                    (tag.clone(), syn.clone()),
                )
            })
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .map(|(sk, (tag, syn))| (sk, tag, syn))
            .filter(|(sk, _, _)| after.as_ref().is_none_or(|a| sk > &a.1))
            .collect();
        let size = match self.synonym_page.load(Ordering::SeqCst) {
            0 => usize::MAX,
            n => n,
        };
        let more = all.len() > size;
        let page: Vec<_> = all.into_iter().take(size).collect();
        let next_token = match (more, page.last()) {
            (true, Some((sk, _, _))) => Some(control_api::tag_synonyms::encode_token(owner, sk)),
            _ => None,
        };
        Ok(control_api::tag_synonyms::SynonymPage {
            entries: page.into_iter().map(|(_, tag, syn)| (tag, syn)).collect(),
            next_token,
        })
    }
    /// One `UpdateItem` of the tag writers. See the header of this file for what the fake refuses and how it reads the spec.
    async fn put_run_tags(
        &self,
        owner: &str,
        run: &harness_protocol::store::RunItem,
        spec: &UpdateSpec,
    ) -> Result<(), StoreError> {
        self.log(format!("put_run_tags {}", run.run_id));
        self.tag_writes
            .lock()
            .unwrap()
            .push((owner.to_string(), run.run_id.clone(), spec.clone()));
        if let Some(reason) = expr_rejects(spec) {
            panic!("DynamoDB would refuse this UpdateItem: {reason}\n{spec:?}");
        }
        if self.tag_write_down.load(Ordering::SeqCst)
            || self.tag_write_fail_run.lock().unwrap().as_deref() == Some(run.run_id.as_str())
        {
            return Err(unavailable("tag write"));
        }
        let key = (owner.to_string(), search_sk(&run.created_at, &run.run_id));
        let mut index = self.index.lock().unwrap();
        if let Some(other) = self.tag_gap.lock().unwrap().pop_front() {
            assert!(
                apply_spec(&mut index, &key, &other),
                "the writer that lands in the gap lost its own race: {other:?}"
            );
        }
        if !apply_spec(&mut index, &key, spec) {
            return Err(StoreError::Conflict);
        }
        if self.tag_ack_lost_as_conflict.load(Ordering::SeqCst) {
            return Err(StoreError::Conflict);
        }
        Ok(())
    }
}

// ---- the tag writers' UpdateItem, read from its own text ----------------------------------------------------------------------

type Image = serde_json::Map<String, Value>;

fn av_json(v: &Av) -> Value {
    match v {
        Av::S(s) => Value::String(s.clone()),
        Av::N(n) => json!(n),
        Av::L(items) | Av::Ss(items) => {
            Value::Array(items.iter().cloned().map(Value::String).collect())
        }
    }
}

fn attribute_of(spec: &UpdateSpec, alias: &str) -> String {
    spec.names
        .get(alias)
        .cloned()
        .unwrap_or_else(|| alias.to_string())
}

fn value_of(spec: &UpdateSpec, alias: &str) -> Value {
    av_json(
        spec.values
            .get(alias)
            .unwrap_or_else(|| panic!("the placeholder {alias} has no value")),
    )
}

/// `text` cut at the commas that are not inside parentheses.
fn split_top(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

fn atom_holds(spec: &UpdateSpec, image: &Image, atom: &str) -> bool {
    let call = |name: &str| {
        atom.strip_prefix(name)
            .and_then(|r| r.strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'))
    };
    if let Some(path) = call("attribute_not_exists") {
        return !image.contains_key(&attribute_of(spec, path.trim()));
    }
    if let Some(path) = call("attribute_exists") {
        return image.contains_key(&attribute_of(spec, path.trim()));
    }
    if let Some((path, value)) = atom.split_once(" = ") {
        return image.get(&attribute_of(spec, path.trim())) == Some(&value_of(spec, value.trim()));
    }
    panic!("this fake cannot judge the condition {atom:?}")
}

/// OR binds looser than AND.
fn condition_holds(spec: &UpdateSpec, image: &Image) -> bool {
    let Some(condition) = spec.condition.as_deref() else {
        return true;
    };
    condition.split(" OR ").any(|alternative| {
        alternative
            .split(" AND ")
            .all(|atom| atom_holds(spec, image, atom.trim()))
    })
}

/// The value of a SET right-hand side against the item as it was: `:v`, `if_not_exists(path, :v)`, and either plus `:n` for a counter.
fn right_side(spec: &UpdateSpec, image: &Image, text: &str) -> Value {
    if let Some((left, right)) = text.rsplit_once(" + ") {
        let number = |v: Value| v.as_i64().unwrap_or_else(|| panic!("{v} is not a number"));
        return json!(
            number(right_side(spec, image, left)) + number(right_side(spec, image, right))
        );
    }
    if let Some(inner) = text
        .strip_prefix("if_not_exists(")
        .and_then(|r| r.strip_suffix(')'))
    {
        let parts = split_top(inner);
        assert_eq!(parts.len(), 2, "if_not_exists takes a path and a value");
        return image
            .get(&attribute_of(spec, parts[0]))
            .cloned()
            .unwrap_or_else(|| value_of(spec, parts[1]));
    }
    value_of(spec, text.trim())
}

/// Applies `spec` to the item at `key` when its condition holds; `false` when it does not (nothing changes).
pub(crate) fn apply_spec(
    index: &mut BTreeMap<(String, String), RunIndexItem>,
    key: &(String, String),
    spec: &UpdateSpec,
) -> bool {
    let mut image: Image = match index.get(key).map(serde_json::to_value) {
        Some(Ok(Value::Object(map))) => map,
        Some(other) => panic!("an item is not an object: {other:?}"),
        None => Image::new(),
    };
    if !condition_holds(spec, &image) {
        return false;
    }
    let body = spec.expression.strip_prefix("SET ").unwrap_or_else(|| {
        panic!(
            "this fake reads SET [REMOVE] expressions: {}",
            spec.expression
        )
    });
    let (sets, removes) = body.split_once(" REMOVE ").unwrap_or((body, ""));
    let mut writes: Vec<(String, Value)> = Vec::new();
    for action in split_top(sets) {
        let (path, right) = action
            .split_once(" = ")
            .unwrap_or_else(|| panic!("a SET action is path = value: {action}"));
        writes.push((
            attribute_of(spec, path.trim()),
            right_side(spec, &image, right.trim()),
        ));
    }
    for path in split_top(removes).into_iter().filter(|p| !p.is_empty()) {
        image.remove(&attribute_of(spec, path));
    }
    image.extend(writes);
    let item: RunIndexItem = serde_json::from_value(Value::Object(image))
        .unwrap_or_else(|e| panic!("the item cannot be read after the update: {e}"));
    index.insert(key.clone(), item);
    true
}

impl World {
    fn shard_events(&self, run_id: &str, shard: u8) -> Vec<Envelope> {
        let mut v: Vec<Envelope> = self
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                e.run_id == run_id && event_shard(e.authority, e.agent_id.as_deref()) == shard
            })
            .cloned()
            .collect();
        v.sort_by(|a, b| a.event_id.cmp(&b.event_id));
        v
    }
}

impl Blobs for &World {
    async fn put(&self, key: &str, body: &[u8]) -> Result<String, StoreError> {
        self.log(format!("blob_put {key}"));
        self.objects
            .lock()
            .unwrap()
            .insert(key.into(), body.to_vec());
        Ok(format!("s3://{BUCKET}/{key}"))
    }
    fn bucket(&self) -> &str {
        BUCKET
    }
    async fn presign_get(
        &self,
        key: &str,
        ttl: Duration,
    ) -> Result<DownloadUrlResponse, StoreError> {
        self.presign_get_version(key, None, ttl).await
    }
    async fn presign_get_version(
        &self,
        key: &str,
        version_id: Option<&str>,
        ttl: Duration,
    ) -> Result<DownloadUrlResponse, StoreError> {
        self.log(format!("presign {key}"));
        self.presigned_versions
            .lock()
            .unwrap()
            .push(version_id.map(str::to_string));
        if self.presign_down.load(Ordering::SeqCst) {
            return Err(unavailable("presign"));
        }
        assert!(ttl <= MAX_PRESIGN, "a SigV4 URL lives at most 7 days");
        self.presigned.lock().unwrap().push((key.into(), ttl));
        Ok(DownloadUrlResponse {
            url: format!(
                "https://{BUCKET}.s3.us-east-1.amazonaws.com/{key}?X-Amz-Signature=0123456789abcdef&X-Amz-Security-Token=SESSIONTOKENVALUE"
            ),
            expires_at: "2026-10-15T13:25:00Z".into(),
            credential_expires_at: None,
        })
    }
    async fn presign_put(
        &self,
        key: &str,
        size: u64,
        sha256_b64: &str,
        tagging: Option<&str>,
        ttl: Duration,
    ) -> Result<control_api::handler::PresignedPut, StoreError> {
        self.log(format!("presign_put {key}"));
        if self.presign_down.load(Ordering::SeqCst) {
            return Err(unavailable("presign"));
        }
        self.presigned_puts
            .lock()
            .unwrap()
            .push((key.into(), size, sha256_b64.into(), ttl));
        let mut headers: BTreeMap<String, String> = [
            ("content-length".to_string(), size.to_string()),
            ("if-none-match".to_string(), "*".to_string()),
            ("x-amz-checksum-sha256".to_string(), sha256_b64.to_string()),
        ]
        .into_iter()
        .collect();
        // Issue 1176: the tag set the PUT signs, as the S3 adapter signs it.
        if let Some(t) = tagging {
            headers.insert("x-amz-tagging".to_string(), t.to_string());
        }
        Ok(control_api::handler::PresignedPut {
            url: format!(
                "https://{BUCKET}.s3.us-east-1.amazonaws.com/{key}?X-Amz-Signature=0123456789abcdef&X-Amz-Security-Token=SESSIONTOKENVALUE"
            ),
            headers,
            expires_at: "2026-10-15T13:25:00Z".into(),
        })
    }
    async fn put_tagging(&self, key: &str, tagging: &str) -> Result<(), StoreError> {
        self.log(format!("tag {key} {tagging}"));
        if self.tag_down.load(Ordering::SeqCst)
            || self.tag_fail_key.lock().unwrap().as_deref() == Some(key)
        {
            return Err(unavailable("object tagging"));
        }
        self.object_tags
            .lock()
            .unwrap()
            .insert(key.into(), tagging.into());
        Ok(())
    }
    /// The tag set of the object as a PUT with `x-amz-tagging` or a tagging call left it, as S3's GetObjectTagging gives it; a tagging
    /// store that does not answer fails the read too, and an absent key is `NoSuchKey`.
    async fn get_tagging(&self, key: &str) -> Result<Vec<(String, String)>, StoreError> {
        self.log(format!("get_tagging {key}"));
        if self.tag_down.load(Ordering::SeqCst) {
            return Err(unavailable("object tagging"));
        }
        if !self.objects.lock().unwrap().contains_key(key) {
            return Err(unavailable("NoSuchKey"));
        }
        Ok(self
            .object_tags
            .lock()
            .unwrap()
            .get(key)
            .map(|set| {
                set.split('&')
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (k, v) = p.split_once('=').unwrap_or((p, ""));
                        (k.to_string(), v.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    async fn list_objects(
        &self,
        prefix: &str,
        start_after: Option<&str>,
        max_keys: usize,
    ) -> Result<control_api::handler::ObjectPage, StoreError> {
        self.log(format!("list {prefix}"));
        if self.objects_down.load(Ordering::SeqCst) {
            return Err(unavailable("object list"));
        }
        let g = self.objects.lock().unwrap();
        let mut keys = g
            .iter()
            .filter(|(k, _)| k.starts_with(prefix) && start_after.is_none_or(|a| k.as_str() > a));
        let objects: Vec<control_api::handler::ObjectInfo> = keys
            .by_ref()
            .take(max_keys)
            .map(|(k, v)| control_api::handler::ObjectInfo {
                key: k.clone(),
                size: v.len() as u64,
                etag: None,
            })
            .collect();
        let truncated = keys.next().is_some();
        Ok(control_api::handler::ObjectPage { objects, truncated })
    }
    async fn exists(&self, key: &str) -> Result<bool, StoreError> {
        self.log(format!("exists {key}"));
        if self.objects_down.load(Ordering::SeqCst)
            || self.key_down.lock().unwrap().as_deref() == Some(key)
        {
            return Err(unavailable("object list"));
        }
        Ok(self.objects.lock().unwrap().contains_key(key))
    }
    async fn read_or_refused(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<control_api::handler::ReadOrRefused, StoreError> {
        self.read_classified(key, max_bytes).await
    }
    async fn read_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Option<ObjectPrefix>, StoreError> {
        self.log(format!("read_prefix {key} {max_bytes}"));
        if self.objects_down.load(Ordering::SeqCst)
            || self.key_down.lock().unwrap().as_deref() == Some(key)
        {
            return Err(unavailable("object read"));
        }
        if let Some(fault) = self.read_faults.lock().unwrap().get(key) {
            return Err(StoreError::Unavailable(fault.clone()));
        }
        // S3 answers a ranged GET with a first byte past the end by 416, and a range of zero bytes is not a range.
        assert!(max_bytes >= 1, "a ranged GET needs at least one byte");
        let g = self.objects.lock().unwrap();
        let Some(bytes) = g.get(key) else {
            if self.no_list_permission.load(Ordering::SeqCst) {
                return Err(unavailable("s3 GET returned 403 AccessDenied"));
            }
            return Ok(None);
        };
        let take = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(Some(ObjectPrefix {
            bytes: bytes[..take].to_vec(),
            size: bytes.len() as u64,
            etag: Some(etag_of(bytes)),
            version_id: Some(version_of(bytes)),
            last_modified: Some(
                self.modified
                    .lock()
                    .unwrap()
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "2020-01-01T00:00:00Z".to_string()),
            ),
        }))
    }
    /// A ranged GET of one named version (`versionId`). A version the bucket no longer holds is S3's 404 `NoSuchVersion`, and
    /// a refused read its 403 `AccessDenied`; the adapter answers both with `None`.
    async fn read_prefix_version(
        &self,
        key: &str,
        version_id: &str,
        max_bytes: u64,
    ) -> Result<Option<ObjectPrefix>, StoreError> {
        self.log(format!(
            "read_prefix_version {key} {version_id} {max_bytes}"
        ));
        if self.objects_down.load(Ordering::SeqCst) {
            return Err(unavailable("object read"));
        }
        assert!(max_bytes >= 1, "a ranged GET needs at least one byte");
        // "Version IDs are ... no more than 1,024 bytes long" (How S3 Versioning works): a longer one is refused by S3 (400).
        assert!(
            !version_id.is_empty() && version_id.len() <= 1024,
            "S3 refuses a version id of {} bytes",
            version_id.len()
        );
        if self.version_denied.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let g = self.versions.lock().unwrap();
        let Some(bytes) = g.get(&(key.to_string(), version_id.to_string())) else {
            return Ok(None);
        };
        let take = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(Some(ObjectPrefix {
            bytes: bytes[..take].to_vec(),
            size: bytes.len() as u64,
            etag: Some(etag_of(bytes)),
            version_id: Some(version_id.to_string()),
            last_modified: Some("2020-01-01T00:00:00Z".to_string()),
        }))
    }
}

impl World {
    /// The read of one object as the S3 adapter classifies it: the object; a refusal that no retry
    /// changes (no such key, or 403 for an absent key when the role may not list the bucket); or a failure that may pass on a retry.
    async fn read_classified(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<control_api::handler::ReadOrRefused, StoreError> {
        use control_api::handler::ReadOrRefused;
        self.log(format!("read_or_refused {key} {max_bytes}"));
        if self.objects_down.load(Ordering::SeqCst) {
            return Err(unavailable("object read"));
        }
        if let Some(fault) = self.read_faults.lock().unwrap().get(key) {
            return Err(StoreError::Unavailable(fault.clone()));
        }
        assert!(max_bytes >= 1, "a ranged GET needs at least one byte");
        let g = self.objects.lock().unwrap();
        let Some(bytes) = g.get(key) else {
            return Ok(ReadOrRefused::Refused(
                if self.no_list_permission.load(Ordering::SeqCst) {
                    "s3 GET returned 403 AccessDenied".to_string()
                } else {
                    "s3 GET returned 404 NoSuchKey".to_string()
                },
            ));
        };
        let take = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(ReadOrRefused::Object(ObjectPrefix {
            bytes: bytes[..take].to_vec(),
            size: bytes.len() as u64,
            etag: Some(etag_of(bytes)),
            version_id: Some(version_of(bytes)),
            // The write time, as `read_prefix` gives it: the S3 adapter reads both through one ranged GET.
            last_modified: Some(
                self.modified
                    .lock()
                    .unwrap()
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "2020-01-01T00:00:00Z".to_string()),
            ),
        }))
    }
}

/// The S3 version id of an object holding `bytes` in this world.
pub fn version_of(bytes: &[u8]) -> String {
    format!("v-{}", &control_api::ids::sha256_hex(bytes)[..16])
}

/// The ETag a single-part upload of `bytes` has in this world (quoted, as S3 sends it).
pub fn etag_of(bytes: &[u8]) -> String {
    format!("\"{}\"", &control_api::ids::sha256_hex(bytes)[..32])
}

impl Execution for &World {
    /// Issue 1336: the repo-gateway's `base-exists`, answered from `branches`, with the gateway's sentence for a missing branch.
    async fn base_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        base_ref: &str,
    ) -> Result<control_api::handler::BaseRead, StoreError> {
        let name = match repo {
            harness_protocol::target::RepoTarget::CodeCommit { name } => name.clone(),
            other => other.to_string(),
        };
        self.log(format!("base_exists {name} {base_ref}"));
        if self.base_read_down.load(Ordering::SeqCst) {
            return Err(StoreError::Unavailable(
                "the repo-gateway could not be invoked".into(),
            ));
        }
        let branch = base_ref.strip_prefix("refs/heads/").unwrap_or(base_ref);
        let held = self
            .branches
            .lock()
            .unwrap()
            .get(&name)
            .cloned()
            .unwrap_or_else(|| vec!["main".to_string()]);
        Ok(if held.iter().any(|b| b == branch) {
            control_api::handler::BaseRead::Exists
        } else {
            control_api::handler::BaseRead::Missing(format!(
                "baseRef refs/heads/{branch} does not exist in cc:{name}"
            ))
        })
    }
    /// Issue 569: the one asynchronous invoke of run-session's op `tag-synonyms`; `false` when the stage names no function.
    async fn request_tag_synonyms(&self, run_ids: &[String]) -> Result<bool, StoreError> {
        if !self.synonym_dispatch_on.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.log(format!("request_tag_synonyms {}", run_ids.len()));
        self.synonym_dispatches
            .lock()
            .unwrap()
            .push(run_ids.to_vec());
        match self.synonym_dispatch_fails.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(true),
        }
    }
    async fn start(&self, name: &str, _: &Value) -> Result<(), StoreError> {
        self.log(format!("start {name}"));
        if let Some(e) = self.start_fails.lock().unwrap().clone() {
            return Err(e);
        }
        self.started.lock().unwrap().push(name.into());
        Ok(())
    }
    async fn start_hold(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        if let Some(e) = self.start_fails.lock().unwrap().clone() {
            return Err(e);
        }
        self.held.lock().unwrap().push((name.into(), input.clone()));
        Ok(())
    }
    /// Row R43: the stop of a run's execution (a cancel that clears the run), recorded in the call log.
    async fn stop(&self, name: &str, _cause: &str) -> Result<(), StoreError> {
        self.log(format!("stop {name}"));
        Ok(())
    }
    /// Row R43: the stop of a held run's hold (a cancel of a run that waits), recorded in the call log.
    async fn stop_hold(&self, name: &str, _cause: &str) -> Result<(), StoreError> {
        self.log(format!("stop_hold {name}"));
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
    async fn instances_available(&self) -> Result<bool, StoreError> {
        self.log("instances_available");
        if self.instances_down.load(Ordering::SeqCst) {
            return Err(StoreError::Unavailable(
                "the parameter read is throttled".into(),
            ));
        }
        Ok(self.instances.load(Ordering::SeqCst))
    }
    async fn deploy_lock(&self) -> Result<Option<control_api::handler::DeployLock>, StoreError> {
        self.log("deploy_lock");
        if self.lock_hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.deploy_lock.lock().unwrap().clone().transpose()
    }
    async fn tpm_use(
        &self,
        region: &str,
        model: &str,
        window_min: u32,
    ) -> control_api::quota::QuotaRead {
        self.log(format!("tpm_use {region} {model} {window_min}"));
        if self.use_hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.tpm_use
            .lock()
            .unwrap()
            .as_ref()
            .map_or(control_api::quota::QuotaRead::NotAsked, |m| {
                m.get(model)
                    .cloned()
                    .unwrap_or(control_api::quota::QuotaRead::NotAsked)
            })
    }
    async fn account_quota(&self, service: &str, code: &str) -> control_api::quota::QuotaRead {
        self.log(format!("account_quota {service} {code}"));
        if self.use_hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.account_quotas.lock().unwrap().as_ref().map_or(
            control_api::quota::QuotaRead::NotAsked,
            |m| {
                m.get(code)
                    .cloned()
                    .unwrap_or(control_api::quota::QuotaRead::NotAsked)
            },
        )
    }
    async fn account_quota_of(
        &self,
        service: &str,
        code: &str,
    ) -> control_api::quota::AccountQuota {
        let set = self
            .account_quotas_of
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.get(code).cloned());
        match set {
            Some(answer) => {
                self.log(format!("account_quota {service} {code}"));
                answer.unwrap_or(control_api::quota::AccountQuota::NotAsked)
            }
            None => self.account_quota(service, code).await.into(),
        }
    }
    async fn sessions_in_use(&self, window_min: u32) -> control_api::quota::QuotaRead {
        self.log(format!("sessions_in_use {window_min}"));
        self.sessions
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(control_api::quota::QuotaRead::NotAsked)
    }
    async fn tpm_quota(&self, region: &str, code: &str) -> control_api::quota::QuotaRead {
        let answer = self
            .quotas
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|m| m.get(code).cloned());
        let Some(answer) = answer else {
            return control_api::quota::QuotaRead::NotAsked;
        };
        self.quota_reads
            .lock()
            .unwrap()
            .push((region.to_string(), code.to_string()));
        if self.quota_hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        answer
    }
}

/// `owner_pk` for assertions about where an item sits.
pub fn pk(owner: &str) -> String {
    owner_pk(owner)
}
