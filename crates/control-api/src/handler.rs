//! `/v1` routing independent of the Lambda event types, so tests drive it directly (architecture
//! section 6.1). Store, S3 and Step Functions access are traits; `crate::aws` implements them.
//!
//! The routes of a direct run: `POST /v1/direct/runs` and `GET /v1/direct/models` (`crate::direct`), the caller's run
//! list with its index and `POST /v1/runs/index` (`crate::run_index`), one run with its cost, its event log read forward or from the end
//! (`crate::chat_events`), its artifacts and their download URLs, the download of its snapshot (`crate::snapshot`),
//! `POST /v1/runs/{runId}/cancel` and `POST /v1/runs/{runId}/input` (`crate::controls`, `crate::input`), the messages to a running Cline
//! (`crate::messages`: send, list, read and withdraw), `GET /v1/models`, `GET /v1/repos`,
//! `POST /v1/admin/repos` and `GET /v1/whoami`, the edit of a run's tags (`crate::tags`: `POST /v1/tags/edit`), the caller's tag synonyms,
//! and a reviewer's decision on a run's advisory risk report with the count of
//! the caller's decisions, which the run
//! detail lists.

use crate::body::parse_body;
use crate::controls;
use crate::ids::now_rfc3339;
use crate::repo_names::{EARLIER_DEFAULT_PREFIX, RepoNames};
/// Re-exported because the [`Store`] methods of the run index take and return it: an implementor in a crate that does not depend on
/// `ham-core` (the shared test stand-in is built into `ham-admin`'s tests) must be able to name it.
pub use ham_core::run_index::RunIndexItem;
use ham_core::run_index::{RowFacts, RunDetailRow, RunRow};
/// Re-exported for the same reason: the tag writers' [`Store::put_run_tags`] takes a spec, and the shared test stand-in applies it.
pub use ham_core::runtag::dynamo::{Av, UpdateSpec};
use harness_protocol::api::ApiError;
use harness_protocol::api::v1::{
    ArtifactView, DownloadUrlResponse, ListArtifactsResponse, ListReposResponse, ListRunsResponse,
    RepoAdminAction, RepoAdminRequest, RepoAdminResponse, RepoAllowView, RunDetail, RunLinks,
    RunSummary, WhoAmIResponse,
};
use harness_protocol::common::is_ulid;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::{MessageView, MessagesPage, SendMessageRequest};
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RepoAllowItem, RunItem,
    TurnItem,
};
use harness_protocol::target::RepoTarget;
use message_ledger::{Admitted, CloseReason, Closed, LedgerError};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

/// The most of the prompt the root Goal item keeps, in bytes. DynamoDB caps an item at 400 KB and the item holds the prompt (`objective`) beside a
/// few small attributes, so a longer prompt is cut here, at a character boundary. The prompt has no size of its own: it is whole in
/// `runs/<runId>/input/request.json`, which is what the worker reads, and the request as a whole is held to the platform's bound. `GET
/// /v1/runs/{id}` gives the whole prompt back from there when the item holds only its head.
pub const OBJECTIVE_ITEM_MAX_BYTES: usize = 256 * 1024;

/// The first `max` bytes of `text`, cut back to a character boundary.
pub fn head_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
/// Events per cursor read; a DynamoDB Query page also stops at 1 MB.
pub const EVENTS_PAGE: usize = 500;
/// Lifetime of an artifact download URL; the session credentials can end it sooner.
pub const DOWNLOAD_URL_TTL: Duration = Duration::from_secs(15 * 60);

/// What [`Execution::end_pause`] found (issue 1420).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseEnd {
    /// The wait of the token ended now.
    Ended,
    /// The wait had ended already: its pause ran out, or a retry of the task holds a newer token.
    Closed,
}

/// What [`Store::put_risk_decision`] found.
#[derive(Clone, Debug, PartialEq)]
pub enum RiskDecisionWrite {
    /// Both rows are written.
    Recorded,
    /// The pointer of the id was there already, with this decision; nothing was written.
    Exists(Box<harness_protocol::risk_decision::RiskDecisionItem>),
}

/// What [`Store::record_cancel`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelWrite {
    /// This cancel is the first: its time and its event are stored.
    Recorded,
    /// A cancel of the run was recorded before, at this time. Nothing was written: the first time stands and no second event exists.
    Already(String),
    /// The run is not `active` (any more). Nothing was written.
    NotActive,
    /// Another writer changed the Run item at the same instant, or the item reads as `active` without the record. Nothing was written,
    /// and a second try may succeed.
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// A conditional write lost to a concurrent writer.
    #[error("conditional write conflict")]
    Conflict,
    /// A `nextToken` this API did not issue to the caller.
    #[error("the page token is not valid for this caller")]
    BadCursor,
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// A call that the stage's own setup refuses (a role without the grant, a parameter name the service does not accept). The same request
    /// fails the same way until an operator finishes the setup. One caller still tells the user to retry: the start. It answers a refused
    /// deployment read with the 503 `unavailable` and its retry words, as it answers a read still throttled (the maintainers' choice in issue
    /// 1329), and a refused start of the run or hold execution (a stage without a hold machine) with the 503 that says the run is recorded but
    /// did not start and asks for a retry with the same Idempotency-Key. The other callers do not tell the user to retry because of it: a
    /// refused read of the deploy lock lets the run start, a refused read of the Instances runtime answers 422 `compute-not-set-up`, a watch
    /// acknowledgment answers 501, prompt help answers 200 with the state `failed`, and a start that cannot wait in the update queue gets the
    /// 409 `stage-updating`, whose words ask for a later try because a deploy holds the stage, not because of the refusal. Only the calls that
    /// name it produce it.
    #[error("the stage is not set up for this request: {0}")]
    NotSetUp(String),
    /// Review of issue 1176: the service answered the call with a refusal of its own (a quota, a name or a resource it does not take), so
    /// it did nothing. A later call may pass (a quota) or not. Only the starts of an execution produce it (`aws::SfnExecution`); a call
    /// that got no answer, a throttle and a fault of the service stay [`StoreError::Unavailable`], because an earlier attempt may have
    /// done the work.
    #[error("refused: {0}")]
    Refused(String),
}

/// Issue 309: one forward page of a shard's events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventsPage {
    pub events: Vec<Envelope>,
    /// The sort key of the last item of the page's consecutive `SEQ` run (a malformed item counts); the cursor with an empty run.
    pub next_after: Option<String>,
    /// Lines for the Lambda's log: `{"event":"event-seq-gap","shard":<n>,"expected":<seq>,"found":<seq>}` when a gap ended the page.
    pub logs: Vec<String>,
}

pub trait Store: Send + Sync {
    /// Writes the claim unless one exists for its caller and key; returns the stored claim.
    fn claim_idempotency(
        &self,
        claim: &IdempotencyItem,
    ) -> impl Future<Output = Result<IdempotencyItem, StoreError>> + Send;
    /// Writes the Run item, the root Goal and `run.created` together; `Conflict` if the run exists.
    fn create_run(
        &self,
        run: &RunItem,
        goal: &GoalItem,
        created: &Envelope,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn get_run(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<RunItem>, StoreError>> + Send;
    /// Puts `run_id` at the end of the stage's queue of starts that wait for an update (the item
    /// [`harness_protocol::store::keys::UPDATE_QUEUE_PK`]) and returns the run that was at its end before, `None` for the first. One write
    /// of one item that names the old value in its answer, so two starts at the same moment are put one behind the other. Defaults to
    /// `NotSetUp`: a store without the queue answers such a start with the 409 of a stage that is being updated.
    fn queue_for_update(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<String>, StoreError>> + Send {
        let _ = run_id;
        async {
            Err(StoreError::NotSetUp(
                "this store keeps no queue of starts that wait for an update".into(),
            ))
        }
    }
    fn get_root_goal(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<GoalItem>, StoreError>> + Send;
    /// Issue 1245: appends `transition_id` to the Run item's `watchAcks`, once, while the item's `watchSession` is `session` and it holds
    /// fewer than [`harness_protocol::session_watch::MAX_WATCH_ACKS`] ids. One conditional write of that one attribute; it touches no other
    /// attribute and not the item's `version`. Defaults to `NotSetUp`: a store without it cannot record an acknowledgment.
    fn record_watch_ack(
        &self,
        run_id: &str,
        session: &str,
        transition_id: &str,
    ) -> impl Future<Output = Result<crate::watch_ack::AckWrite, StoreError>> + Send {
        let _ = (run_id, session, transition_id);
        async {
            Err(StoreError::NotSetUp(
                "this store cannot record a watch acknowledgment".into(),
            ))
        }
    }
    /// Issue 1262: the newest decision records the run's direct agent posted (`RUN#<run>` / `DECISIONS#direct`), one `GetItem`; `None` when it
    /// posted none. No default (issue 1536): a store that cannot read them must say so.
    fn decisions_of(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<harness_protocol::decisions::DecisionsItem>, StoreError>>
    + Send;
    /// Issue 763: writes one risk decision as two rows of the run's partition in one transaction: the history row
    /// (`RISKDEC#<decidedAt>#<decisionId>`) and the pointer (`RISKID#<decisionId>`, under `attribute_not_exists(PK)`). A pointer that is there
    /// already is [`RiskDecisionWrite::Exists`] with the stored decision, and nothing is written. Defaults to `NotSetUp`: a store that keeps no
    /// decisions records none, and the route answers 501.
    fn put_risk_decision(
        &self,
        run_id: &str,
        item: &harness_protocol::risk_decision::RiskDecisionItem,
    ) -> impl Future<Output = Result<RiskDecisionWrite, StoreError>> + Send {
        let _ = (run_id, item);
        async {
            Err(StoreError::NotSetUp(
                "this store cannot record a risk decision".into(),
            ))
        }
    }
    /// Issue 763: the stored risk decision of one id, a consistent `GetItem` of its pointer (`RISKID#<decisionId>`); `None` when there is
    /// none. Defaults to `None`.
    fn risk_decision_by_id(
        &self,
        run_id: &str,
        decision_id: &str,
    ) -> impl Future<
        Output = Result<Option<harness_protocol::risk_decision::RiskDecisionItem>, StoreError>,
    > + Send {
        let _ = (run_id, decision_id);
        async { Ok(None) }
    }
    /// Issue 763: one Query page of the run's risk decisions newest first (`begins_with(SK, "RISKDEC#")`, `ScanIndexForward` false), at most
    /// `limit` rows when given, and whether the page had a next key. The run detail passes `None` (DynamoDB's own 1 MB page is the bound,
    /// then the reply's), the calibration `Some(1)`. Defaults to none.
    fn risk_decisions(
        &self,
        run_id: &str,
        limit: Option<i32>,
    ) -> impl Future<
        Output = Result<(Vec<harness_protocol::risk_decision::RiskDecisionItem>, bool), StoreError>,
    > + Send {
        let _ = (run_id, limit);
        async { Ok((Vec::new(), false)) }
    }
    /// The owner's runs, newest first, one page at a time.
    fn list_runs(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> impl Future<Output = Result<(Vec<RunItem>, Option<String>), StoreError>> + Send;
    /// The page token of [`Store::list_runs`] for the runs after `run`, for a call that ends inside a page; `None` when the store makes none,
    /// and the call then goes on to the end of the page.
    fn runs_after(&self, run: &RunItem) -> Option<String> {
        let _ = run;
        None
    }
    /// Issue 1361: one page of the runs of every owner (`GET /v1/admin/runs`, operator principals only), in the order the store hands them
    /// out: one Scan of index GSI1, which holds only Run items. The page token is bound to `caller` as [`Store::list_runs`] binds its own;
    /// a token of another caller is [`StoreError::BadCursor`]. Defaults to `NotSetUp`: a store without the scan lists no stage runs.
    fn scan_runs(
        &self,
        caller: &str,
        next: Option<&str>,
    ) -> impl Future<Output = Result<(Vec<RunItem>, Option<String>), StoreError>> + Send {
        let _ = (caller, next);
        async {
            Err(StoreError::NotSetUp(
                "this store cannot list the runs of every owner".into(),
            ))
        }
    }
    /// One shard's events after the cursor, in `eventId` order.
    fn events(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<Envelope>, StoreError>> + Send;
    /// Issue 309: the forward page of `GET /v1/runs/{runId}/events`: the events after the cursor, the cursor that follows them
    /// (`nextAfter`) and the log lines of the read. The AWS store advances only along consecutive store-assigned `SEQ` (`aws.rs`). The
    /// default reads [`events`](Self::events) and takes the cursor from the last event, as before.
    fn events_page(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> impl Future<Output = Result<EventsPage, StoreError>> + Send {
        async move {
            let events = self.events(run_id, shard, after, limit).await?;
            let next_after = events
                .last()
                .map(|e| e.event_id.clone())
                .or_else(|| after.map(str::to_string));
            Ok(EventsPage {
                events,
                next_after,
                logs: Vec::new(),
            })
        }
    }
    /// The run's `ART#` items in `artifactId` order.
    fn list_artifacts(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Vec<ArtifactItem>, StoreError>> + Send;
    fn get_artifact(
        &self,
        run_id: &str,
        artifact_id: &str,
    ) -> impl Future<Output = Result<Option<ArtifactItem>, StoreError>> + Send;
    /// Queues one control for an agent; `Conflict` if its id exists.
    fn put_control(
        &self,
        control: &ControlItem,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Issue 1375: queues the control of an accepted answer and writes `event`, the service's word that it accepted it, in one write, so the
    /// two are one fact; `Conflict` if the control's id exists, and then neither is written. A store that keeps no events queues the
    /// control alone.
    fn put_answer(
        &self,
        control: &ControlItem,
        event: &Envelope,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = event;
        async move { self.put_control(control).await }
    }
    /// Issue 1281: queues the control whole, over one of the same id that an earlier attempt left (the
    /// switch of a message whose earlier admission failed, perhaps with another model), so it is handed out again. A store that cannot
    /// replace puts it as [`Self::put_control`] does and keeps one that is there.
    fn replace_control(
        &self,
        control: &ControlItem,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        async move {
            match self.put_control(control).await {
                Ok(()) | Err(StoreError::Conflict) => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
    /// Issue 1281: takes a queued control back by marking it handed out (`deliveredAt`), so the internal API
    /// never hands it out; `false` when there is no such control. A store that cannot reports itself unavailable.
    fn retire_control(
        &self,
        run_id: &str,
        agent_id: &str,
        control_id: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let _ = (run_id, agent_id, control_id);
        async {
            Err(StoreError::Unavailable(
                "this store cannot take a control back".into(),
            ))
        }
    }
    /// One event of one shard by id (protocol 1.37.0, the user correction path: the answer route proves the question exists). A store
    /// that has not implemented it reports itself unavailable.
    fn get_event(
        &self,
        _run_id: &str,
        _shard: u8,
        _event_id: &str,
    ) -> impl Future<Output = Result<Option<Envelope>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store reads no single event".into(),
            ))
        }
    }
    /// Issue 1281: the protocol of the worker image a run's sessions run on, as run-session records it on the Run item
    /// (the attribute `imageProtocol`, issue 1247, which `RunItem` does not type): one consistent `GetItem` of that one attribute. `None` when
    /// none is recorded (a run whose first session was not pinned yet, a stage before the record). Defaults to `None`: a store that keeps no
    /// such record answers as for this build.
    fn image_protocol_of(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<String>, StoreError>> + Send {
        let _ = run_id;
        async { Ok(None) }
    }
    /// One queued control by its id (protocol 1.37.0): the answer route compares a repeated answer with the stored one.
    fn get_control(
        &self,
        _run_id: &str,
        _agent_id: &str,
        _control_id: &str,
    ) -> impl Future<Output = Result<Option<ControlItem>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store reads no single control".into(),
            ))
        }
    }
    /// Removes `deliveredAt` from a control agentd never acknowledged (protocol 1.37.0), under the condition that it is set; `false`
    /// when it was not.
    fn rearm_control(
        &self,
        _run_id: &str,
        _agent_id: &str,
        _control_id: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store cannot re-arm a control".into(),
            ))
        }
    }
    /// The newest `limit` events of one shard, returned oldest first (protocol 1.37.0: the run list's tail read).
    fn latest_events(
        &self,
        _run_id: &str,
        _shard: u8,
        _limit: usize,
    ) -> impl Future<Output = Result<Vec<Envelope>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store has no tail read".into(),
            ))
        }
    }
    /// Issue 1548: [`Store::latest_events`] as they were up to a second ago, for a page of the run list.
    fn recent_events(
        &self,
        run_id: &str,
        shard: u8,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<Envelope>, StoreError>> + Send {
        self.latest_events(run_id, shard, limit)
    }
    /// The newest `limit` events of one shard strictly older than `before` (the newest overall when `None`), returned oldest first.
    /// A reverse Query that follows `LastEvaluatedKey` until `limit` events are found or the shard is read.
    fn events_before(
        &self,
        _run_id: &str,
        _shard: u8,
        _before: Option<&str>,
        _limit: usize,
    ) -> impl Future<Output = Result<Vec<Envelope>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store has no reverse event read".into(),
            ))
        }
    }
    /// At most `limit` of the agent's controls whose ids lie from `oldest` to `newest` (both inclusive; `SK BETWEEN CTRL#<agent>#<oldest>
    /// AND CTRL#<agent>#<newest>`, in id order, a consistent read) and whether more exist.
    fn list_controls(
        &self,
        _run_id: &str,
        _agent_id: &str,
        _oldest: &str,
        _newest: &str,
        _limit: usize,
    ) -> impl Future<Output = Result<(Vec<ControlItem>, bool), StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store cannot list controls".into(),
            ))
        }
    }
    /// The caller's run-index items whose runs were created from `oldest` to `newest` (both inclusive, RFC 3339 as stored): one Query of
    /// the owner partition, every page. A store with no index answers none.
    fn run_index_between(
        &self,
        _owner: &str,
        _oldest: &str,
        _newest: &str,
    ) -> impl Future<Output = Result<Vec<RunIndexItem>, StoreError>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Issue 1548: the index item of one run of `owner`, as it is now.
    fn run_index_item(
        &self,
        owner: &str,
        created_at: &str,
        run_id: &str,
    ) -> impl Future<Output = Result<Option<RunIndexItem>, StoreError>> + Send {
        async move {
            let items = self.run_index_between(owner, created_at, created_at);
            Ok(items.await?.into_iter().find(|i| i.run_id == run_id))
        }
    }
    /// Writes the start fields of the run's index item where they are not set yet and touches nothing else; `true` when the item was
    /// absent or lacked its prompt head, `false` when it was complete. A store with no index writes nothing.
    fn put_run_index(
        &self,
        _owner: &str,
        _item: &RunIndexItem,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async { Ok(false) }
    }
    /// What a tag edit needs of the run's search item: one consistent `GetItem` of the item under `owner`'s partition that projects the
    /// ids, the repository, the three lists an edit reads or replaces and the revision, and nothing else. `None` when the run has no item
    /// yet. A store with no index reports itself unavailable, so an edit never reads an absent index as an empty one.
    fn get_run_tag_state(
        &self,
        _owner: &str,
        _run: &RunItem,
    ) -> impl Future<Output = Result<Option<TagRead>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store holds no search items".into(),
            ))
        }
    }
    /// Issue 569: one page of `owner`'s synonym items (`crate::tag_synonyms`): one `Query` of the owner's partition with the sort key
    /// beginning `TSYN#` (`ham_core::runtag::dynamo::synonyms_query`), from the page `next` names. A token that was not issued to `owner`
    /// for this dictionary is `Err(StoreError::BadCursor)`.
    fn list_tag_synonyms(
        &self,
        _owner: &str,
        _next: Option<&str>,
    ) -> impl Future<Output = Result<crate::tag_synonyms::SynonymPage, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store holds no tag synonyms".into(),
            ))
        }
    }
    /// One `UpdateItem` of a tag edit on the run's search item under `owner`'s partition: the expression, condition, names and values of
    /// `spec` as they are (`ham_core::runtag::dynamo::edit_update`). `Err(StoreError::Conflict)` when its condition failed, which is a lost
    /// race: nothing was written.
    fn put_run_tags(
        &self,
        _owner: &str,
        _run: &RunItem,
        _spec: &UpdateSpec,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store cannot write tags".into(),
            ))
        }
    }
    /// Every repository allowlist entry, in target order.
    fn repo_allow_list(
        &self,
    ) -> impl Future<Output = Result<Vec<RepoAllowItem>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store holds no allowlist".into(),
            ))
        }
    }
    /// The allowlist entry of one target, under the key the repo-gateway reads (issue 1164: a start for a `cc:` repository). The default finds it
    /// in [`Store::repo_allow_list`]; the DynamoDB store reads the one item.
    fn repo_allow_get(
        &self,
        target: &RepoTarget,
    ) -> impl Future<Output = Result<Option<RepoAllowItem>, StoreError>> + Send {
        async move {
            let key = target.allowlist_key();
            Ok(self
                .repo_allow_list()
                .await?
                .into_iter()
                .find(|i| i.target.allowlist_key() == key))
        }
    }
    /// Writes the entry and adds its target to the listing, together.
    fn repo_allow_put(
        &self,
        _item: &RepoAllowItem,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store holds no allowlist".into(),
            ))
        }
    }
    /// Deletes the entry and removes its target from the listing, together; absent is a success.
    fn repo_allow_delete(
        &self,
        _target: &RepoTarget,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store holds no allowlist".into(),
            ))
        }
    }
    /// The run's Agent and Turn items, for its cost (W10). A store without them (the test fakes)
    /// reports none, so the run shows no cost.
    fn run_usage(&self, run_id: &str) -> impl Future<Output = Result<RunUsage, StoreError>> + Send {
        let _ = run_id;
        async { Ok(RunUsage::default()) }
    }
    /// The Turn items of the direct agent of each run, from its id and the number of its sessions, for the tokens of a page's active rows
    /// (issues 1335 and 1548), and a log line for each item that does not parse. A default for the fakes.
    fn turns_of(
        &self,
        runs: &[(String, u32)],
    ) -> impl Future<Output = Result<(Vec<TurnItem>, Vec<String>), StoreError>> + Send {
        async move {
            let mut turns = Vec::new();
            for (run_id, _) in runs {
                turns.extend(self.run_usage(run_id).await?.turns);
            }
            Ok((turns, Vec::new()))
        }
    }
    /// The run's Agent items (`ham agents`, steer, cancel, the shell target).
    fn list_agents(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<Vec<AgentItem>, StoreError>> + Send {
        async move { Ok(self.run_usage(run_id).await?.agents) }
    }
    /// Records the user's keep-the-work cancel on a run that is `active`, once: the Run item's `cancelRequestedAt` (set to `at`
    /// only while the status is `active` and the attribute is absent) and `event`, in one write, so the record and its event are one
    /// fact. It touches no other attribute and not the item's `version`. A store that cannot change a run reports itself unavailable.
    fn record_cancel(
        &self,
        run_id: &str,
        at: &str,
        event: &Envelope,
    ) -> impl Future<Output = Result<CancelWrite, StoreError>> + Send {
        let _ = (run_id, at, event);
        async {
            Err(StoreError::Unavailable(
                "this store cannot change a run".into(),
            ))
        }
    }
    /// Writes `run` and `goal` (each at its stored version plus one) and `event`, together;
    /// `Conflict` if either item changed since it was read.
    fn update_run(
        &self,
        run: &RunItem,
        goal: Option<&GoalItem>,
        event: Option<&Envelope>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (run, goal, event);
        async {
            Err(StoreError::Unavailable(
                "this store cannot change a run".into(),
            ))
        }
    }
    /// Admits a message of the user to the run: the ledger writes the message, the run's control item and
    /// the owner's counter in one transaction. A store without a ledger (the test fakes) reports itself unavailable.
    fn message_admit(
        &self,
        _run_id: &str,
        _principal: &str,
        _req: &SendMessageRequest,
    ) -> impl Future<Output = Result<Admitted, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// Issue 1393: [`Self::message_admit`] of a message whose branch the repo-gateway staged: the ledger stores the message with `staged`
    /// (`message_ledger::Ledger::admit_staged`). Defaults to [`Self::message_admit`], which a store answers alike when nothing is staged.
    fn message_admit_staged(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        staged: Option<harness_protocol::messages::StagedMessageBranch>,
    ) -> impl Future<Output = Result<Admitted, LedgerError>> + Send {
        let _ = staged;
        self.message_admit(run_id, principal, req)
    }
    /// Issue 1393: the branch stored with a message (`MessageItem::fetch_branch`), or none. Defaults to none: a store without a ledger keeps
    /// no branch.
    fn message_staged_branch(
        &self,
        _run_id: &str,
        _message_id: &str,
    ) -> impl Future<
        Output = Result<Option<harness_protocol::messages::StagedMessageBranch>, LedgerError>,
    > + Send {
        async { Ok(None) }
    }
    /// Protocol 1.90.0 (issue 1393): [`Self::message_admit`] of a message whose branch the repo-gateway stages off the
    /// request path: the ledger stores it with `stage` (`message_ledger::Ledger::admit_with_stage`). Defaults to [`Self::message_admit`].
    fn message_admit_with_stage(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        stage: harness_protocol::messages::MessageFetchStage,
    ) -> impl Future<Output = Result<Admitted, LedgerError>> + Send {
        let _ = stage;
        self.message_admit(run_id, principal, req)
    }
    /// Protocol 1.90.0 (issue 1393): the stage stored with a message (`MessageItem::fetch_stage`), or none. Defaults to
    /// none.
    fn message_stage(
        &self,
        _run_id: &str,
        _message_id: &str,
    ) -> impl Future<
        Output = Result<Option<harness_protocol::messages::MessageFetchStage>, LedgerError>,
    > + Send {
        async { Ok(None) }
    }
    /// Protocol 1.90.0 (issue 1393): the repo-gateway ran out of tries to stage the branch of `message_id`: moves the stored stage from pending to
    /// failed with `reason` (`message_ledger::Ledger::fail_stage`); `Ok(true)` when it moved. Defaults to a store without a ledger.
    fn message_fail_stage(
        &self,
        _run_id: &str,
        _message_id: &str,
        _reason: &str,
    ) -> impl Future<Output = Result<bool, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// One message of the run, as the owner sees it.
    fn message_get(
        &self,
        _run_id: &str,
        _message_id: &str,
    ) -> impl Future<Output = Result<Option<MessageView>, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// The run's messages in the order admitted, with the session and whether the run still takes messages.
    fn message_list(
        &self,
        _run_id: &str,
    ) -> impl Future<Output = Result<MessagesPage, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// Withdraws a message nobody has claimed.
    fn message_withdraw(
        &self,
        _run_id: &str,
        _message_id: &str,
    ) -> impl Future<Output = Result<MessageView, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// Closes the run to messages and rejects the open ones (a cancel: `run-cancelled`). A store without a ledger has none to close.
    fn message_close(
        &self,
        _run_id: &str,
        _reason: CloseReason,
    ) -> impl Future<Output = Result<Closed, LedgerError>> + Send {
        async { Ok(Closed::default()) }
    }
    /// Issue 1510: when the run was closed to messages (`message_ledger::Ledger::closed_at`); `None` while it is open, and from a store
    /// without a ledger.
    fn message_closed_at(
        &self,
        _run_id: &str,
    ) -> impl Future<Output = Result<Option<String>, LedgerError>> + Send {
        async { Ok(None) }
    }
    /// What the harness records about a run's stored conversation: whether its image writes one and what the worker declared at
    /// turn-complete. A store that has not implemented it reports a run whose image writes none.
    fn transcript_facts(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<crate::transcript::TranscriptFacts, StoreError>> + Send {
        let _ = run_id;
        async { Ok(crate::transcript::TranscriptFacts::default()) }
    }
    /// One read of an owner's search items: the partition `owner_pk`, sort keys from `sk_floor` up, newest first, after
    /// `sk_after` when set, at most `limit` items. A store that has not implemented it reports itself unavailable.
    fn search_items(
        &self,
        owner_pk: &str,
        sk_floor: &str,
        sk_after: Option<&str>,
        limit: usize,
    ) -> impl Future<Output = Result<crate::search::SearchPage, StoreError>> + Send {
        let _ = (owner_pk, sk_floor, sk_after, limit);
        async {
            Err(StoreError::Unavailable(
                "this store holds no search items".into(),
            ))
        }
    }
}

fn no_ledger() -> LedgerError {
    LedgerError::Unavailable("this store keeps no messages".into())
}

/// What a tag edit reads of a run's search item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagRead {
    /// The item as the list row reads it, narrowed to the attributes of the projection: a tag attribute of a wrong type reads as no value.
    pub item: RunIndexItem,
    /// The attributes an edit replaces or compares against (`runTagsUser`, `runTagsOff`, `runTagsRev`) that the item holds and the reader
    /// could not take as written, or `item` when the whole item could not be read. An edit on such a run is refused: writing over a list
    /// nobody can read would destroy it.
    pub unreadable: Vec<String>,
}

/// A run's Agent and Turn items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunUsage {
    pub agents: Vec<AgentItem>,
    pub turns: Vec<TurnItem>,
    /// What the stored conversation summary of a turn declares as the tokens of the prompts that answered (the Turn item's
    /// `transcript.answeredTokens`), by agent and turn number. A turn whose summary declares none has no entry: a worker that
    /// predates the member, a session that left no summary.
    pub answered: std::collections::BTreeMap<(String, u32), u64>,
}

pub trait Blobs: Send + Sync {
    /// Stores a JSON object; returns its `s3://` URI.
    fn put(
        &self,
        key: &str,
        body: &[u8],
    ) -> impl Future<Output = Result<String, StoreError>> + Send;
    /// Protocol 1.90.0 (issue 1393): stores `body` at `key` only when no object is there (S3's `If-None-Match: *`). `Ok(true)`: written;
    /// `Ok(false)`: an object was there and is kept. A store that cannot write so reports itself unavailable.
    fn put_absent(
        &self,
        key: &str,
        body: &[u8],
        content_type: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let _ = (key, body, content_type);
        async {
            Err(StoreError::Unavailable(
                "this blob store cannot write an object only where none is".into(),
            ))
        }
    }
    /// The artifacts bucket; `put` and `presign_get` address keys in it.
    fn bucket(&self) -> &str;
    /// A presigned GET of one object and the URL's true expiry: `ttl` after signing, or the
    /// signing credentials' expiry when that is sooner.
    fn presign_get(
        &self,
        key: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<DownloadUrlResponse, StoreError>> + Send;
    /// At most `max_keys` (1 to 1,000) objects under `prefix` whose keys sort after `start_after`, in key order (S3 ListObjectsV2 with
    /// StartAfter). A client that cannot list reports itself unavailable.
    fn list_objects(
        &self,
        prefix: &str,
        start_after: Option<&str>,
        max_keys: usize,
    ) -> impl Future<Output = Result<ObjectPage, StoreError>> + Send {
        let _ = (prefix, start_after, max_keys);
        async { Err(StoreError::Unavailable("this client cannot list".into())) }
    }
    /// One object's bytes, refused above `max_bytes`, and only while its ETag is `if_match` when that is set. `None`: no such key.
    fn get_object(
        &self,
        key: &str,
        max_bytes: usize,
        if_match: Option<&str>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ObjectError>> + Send {
        let _ = (key, max_bytes, if_match);
        async {
            Err(ObjectError::Store(StoreError::Unavailable(
                "this client cannot read objects".into(),
            )))
        }
    }
    /// [`Blobs::presign_get`] for one version of the object (`versionId` in the signed URL), so the URL keeps naming the bytes whose header
    /// was checked after the key is overwritten. A store that has no versions ignores `version_id`.
    fn presign_get_version(
        &self,
        key: &str,
        version_id: Option<&str>,
        ttl: Duration,
    ) -> impl Future<Output = Result<DownloadUrlResponse, StoreError>> + Send {
        let _ = version_id;
        self.presign_get(key, ttl)
    }
    /// Issue 1146 (protocol 1.74.0): a presigned single PUT of `key`, signed now for `ttl`, whose signed headers are `content-length`
    /// (`size`), `x-amz-checksum-sha256` (`sha256_b64`, the base64 of the file's SHA-256) and `if-none-match: *`: S3 refuses a body of another
    /// length or SHA-256 and a key that holds an object already. The headers the client must send come back with the URL (lowercase names);
    /// the expiry is the sooner of `ttl` and the signing credentials' own, as for [`Blobs::presign_get`]. Issue 1176: `tagging` (a URL-encoded
    /// tag set, `k=v`) is signed as `x-amz-tagging` too, so the object is written with that tag set. A client that cannot presign a PUT
    /// reports itself unavailable.
    fn presign_put(
        &self,
        key: &str,
        size: u64,
        sha256_b64: &str,
        tagging: Option<&str>,
        ttl: Duration,
    ) -> impl Future<Output = Result<PresignedPut, StoreError>> + Send {
        let _ = (key, size, sha256_b64, tagging, ttl);
        async {
            Err(StoreError::Unavailable(
                "this blob store cannot presign a PUT".into(),
            ))
        }
    }
    /// Issue 1176: replaces the tag set of the current version of `key` with `tagging` (`k=v`, S3 PutObjectTagging). A client that cannot
    /// tag reports itself unavailable.
    fn put_tagging(
        &self,
        key: &str,
        tagging: &str,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (key, tagging);
        async {
            Err(StoreError::Unavailable(
                "this blob store cannot tag an object".into(),
            ))
        }
    }
    /// Review of issue 1176: the tag set of the current version of `key` as (key, value) pairs, in the store's order (S3 GetObjectTagging,
    /// which reads no byte of the object). A client that cannot read tags reports itself unavailable.
    fn get_tagging(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Vec<(String, String)>, StoreError>> + Send {
        let _ = key;
        async {
            Err(StoreError::Unavailable(
                "this blob store cannot read the tags of an object".into(),
            ))
        }
    }
    /// Whether an object named exactly `key` exists, asked by a bucket LISTING with the key as the prefix (`s3:ListBucket`, which the role is
    /// granted for the prefix of one key only). A GET of an absent key is 403 for a role that may not list the bucket, and 404 only for one
    /// that may, so "absent" and "not allowed" cannot be told apart by a read. The default reads one byte, for a store that answers an absent
    /// key with `None`.
    fn exists(&self, key: &str) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async move { Ok(self.read_prefix(key, 1).await?.is_some()) }
    }
    /// [`Blobs::read_prefix`] for a caller that goes on without the object. A
    /// refusal is every answer of the store that a retry cannot change: no such key (HTTP 404), a read the role is not allowed (HTTP 403,
    /// which is also what S3 answers for an absent key to a role that may not list the bucket), and any other refusal of the request
    /// itself. `Err` is only a failure that may pass on a retry: a fault of the store (HTTP 5xx), a throttle, a timeout, a connection
    /// that failed. The default asks `read_prefix`, for a store that tells an absent key apart and refuses nothing else.
    fn read_or_refused(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> impl Future<Output = Result<ReadOrRefused, StoreError>> + Send {
        async move {
            Ok(match self.read_prefix(key, max_bytes).await? {
                Some(object) => ReadOrRefused::Object(object),
                None => ReadOrRefused::Refused("no such key".to_string()),
            })
        }
    }
    /// The first `max_bytes` (at least 1) of one object with its whole size, ETag, version and write time (a ranged GET); `None` when the
    /// key does not exist.
    fn read_prefix(
        &self,
        _key: &str,
        _max_bytes: u64,
    ) -> impl Future<Output = Result<Option<ObjectPrefix>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this blob store has no ranged read".into(),
            ))
        }
    }
    /// [`Blobs::read_prefix`] of one named version of an object (`versionId` on the ranged GET), for a copy that a newer copy
    /// replaced at its key. `None` when the store does not give that version: it is gone (the bucket removes a replaced version
    /// after its rule), it never existed, or its read is refused. A store that reads no named version reports itself unavailable.
    fn read_prefix_version(
        &self,
        _key: &str,
        _version_id: &str,
        _max_bytes: u64,
    ) -> impl Future<Output = Result<Option<ObjectPrefix>, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this blob store reads no named version".into(),
            ))
        }
    }
}

/// What [`Blobs::read_or_refused`] gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOrRefused {
    /// The object, as [`Blobs::read_prefix`] gives it.
    Object(ObjectPrefix),
    /// The store says that the object is absent or may not be read, and a retry cannot change that answer. The text is the store's own
    /// reason, for the log.
    Refused(String),
}

/// One object of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub key: String,
    pub size: u64,
    pub etag: Option<String>,
}

/// A presigned PUT ([`Blobs::presign_put`], issue 1146): the URL, the headers the client sends with it (lowercase names, all of them signed)
/// and when the URL stops working (RFC 3339).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresignedPut {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub expires_at: String,
}

/// A page of a listing: the objects in key order, and whether the bucket holds more after the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectPage {
    pub objects: Vec<ObjectInfo>,
    pub truncated: bool,
}

/// Why an object was not returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectError {
    /// It is larger than the caller allows.
    TooLarge,
    /// Its ETag is no longer the one the listing showed.
    Changed,
    Store(StoreError),
}

/// The first bytes of an object and what S3 said about the whole object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectPrefix {
    pub bytes: Vec<u8>,
    /// The whole object's size.
    pub size: u64,
    /// The object's ETag as S3 sends it (quoted).
    pub etag: Option<String>,
    /// The version of the object that was read (`x-amz-version-id`), when the bucket keeps versions.
    pub version_id: Option<String>,
    /// The object's write time, RFC 3339 UTC to the second.
    pub last_modified: Option<String>,
}

/// Issue 1336: the repo-gateway's answer to whether a base branch exists (its read-only operation `base-exists`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseRead {
    /// The repository holds the branch.
    Exists,
    /// The repository does not hold it: the gateway's sentence (`baseRef <ref> does not exist in cc:<name>`).
    Missing(String),
    /// The stage names no repo-gateway for the check (`REPO_GATEWAY_FUNCTION` unset): no base is read, as before issue 1336.
    NotAsked,
}

/// Issue 1393: the repo-gateway's answer to the stage of a branch a message brings in (its operation `fetch-branch`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchStage {
    /// The branch was written at the message's key.
    Staged(harness_protocol::messages::StagedMessageBranch),
    /// The gateway refused it: the branch is not in the repository, or the target fails a check; its sentence.
    Refused(String),
    /// Protocol 1.90.0 (issue 1393): the branch is in the repository and its stage was handed to the repo-gateway off the
    /// request path (an asynchronous invoke Lambda accepted); the gateway writes the object at the message's key.
    Enqueued,
}

pub trait Execution: Send + Sync {
    /// Protocol 1.90.0 (issue 1393): the stage a message's branch gets. The Lambda's client reads the
    /// branch's ref (a branch the repository lacks is [`BranchStage::Refused`]) and hands the stage to the repo-gateway asynchronously
    /// ([`BranchStage::Enqueued`]), with `base`, the commit the session's clone holds, which the bundle leaves out. `Err` is a call that did
    /// not come back with an answer. Defaults to `NotSetUp`: a client without the gateway stages no branch.
    fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> impl Future<Output = Result<BranchStage, StoreError>> + Send {
        let _ = (run_id, message_id, repo, branch, base);
        async {
            Err(StoreError::NotSetUp(
                "this stage names no repo-gateway for a message's branch".into(),
            ))
        }
    }
    /// Protocol 1.90.0 (issue 1393): only the asynchronous invoke of the stage of a message's branch, for a branch whose ref the caller has read
    /// already ([`Self::base_exists`]), so the request path asks the gateway for the ref once. `Ok(BranchStage::Enqueued)` is the 202 Lambda gave
    /// it; `Err` is an invoke that was refused or got no answer. Defaults to [`Self::stage_message_branch`] (a client that reads and stages in one
    /// call).
    fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> impl Future<Output = Result<BranchStage, StoreError>> + Send {
        self.stage_message_branch(run_id, message_id, repo, branch, base)
    }
    /// Issue 1336: asks the repo-gateway whether `base_ref` exists in `repo` (a `cc:` target), for the start check. `Err` is a call that did
    /// not come back with an answer. Defaults to [`BaseRead::NotAsked`]: an execution client without the gateway reads no base.
    fn base_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        base_ref: &str,
    ) -> impl Future<Output = Result<BaseRead, StoreError>> + Send {
        let _ = (repo, base_ref);
        async { Ok(BaseRead::NotAsked) }
    }
    /// Issue 1503: whether `repo` (a `cc:` target) holds `commit`, for the refusal of a review of a commit the run's branch does not hold;
    /// `delivered` is the head the reviewed run delivered, a commit of the same repository. `Err` is a call that did not say. Defaults to an
    /// error: an execution client without the repo-gateway reads no repository.
    fn commit_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let _ = (repo, commit, delivered);
        async {
            Err(StoreError::NotSetUp(
                "this stage names no repo-gateway to read a commit with".into(),
            ))
        }
    }
    /// Starts the `run` execution `name`; a start of a name that already has one is a success.
    fn start(
        &self,
        name: &str,
        input: &Value,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// The deployment new runs execute on (a deploy that changes only another stack leaves this Lambda's containers running). The SSM
    /// adapter reads it on every call; the Lambda's `crate::stage_reads::StageReads` keeps it for `DEPLOYMENT_KEEP` and drops it when a look
    /// at the deploy lock finds the lock of a deploy at work (`crate::admission::a_deploy_is_at_work`, issue 1329). `Err(Unavailable)` is a
    /// read that may pass on a retry (a throttle, a service fault, no answer); `Err(NotSetUp)` is a read the stage's own setup refuses (a missing
    /// grant), which the start answers with the same 503. Issue 1329, part c: in the Lambda `crate::stage_values::StageValues` answers it from the
    /// function's variable `HAMH_STAGE_DEPLOYED` with no call while the deploy wrote it. Defaults to none recorded.
    fn deployment(&self) -> impl Future<Output = Result<DeployedAs, StoreError>> + Send {
        async { Ok(DeployedAs::default()) }
    }
    /// Whether the stage has an Instances worker runtime: its runtime ARN is published as the SSM parameter
    /// `<deployment prefix>/worker-python-instances-runtime-arn`. Asked for a request that names `instances`, and by the check of a start
    /// whose machine is `auto`; a start of another word never asks, so a stage whose role cannot read the parameter yet still starts every other run. Defaults to no. `Ok(false)` is a stage without the parameter; `Err(Unavailable)` is a read
    /// that may pass on a retry (a throttle, a service fault, no answer); `Err(NotSetUp)` is a read the stage's own setup refuses (a missing grant).
    /// Issue 1329, part c: in the Lambda the `instances` member of `HAMH_STAGE_DEPLOYED` answers it with no call while the deploy wrote it.
    fn instances_available(&self) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async { Ok(false) }
    }
    /// The stage's deploy lock: the SSM parameter `<deployment prefix>/deploy-lock` that setup and deploy create before they change the stage,
    /// write again while they work and delete at the end. `Ok(None)` is a stage without the parameter, the normal case; `Err(Unavailable)` is a read
    /// that may pass on a retry (a throttle, a service fault, no answer); `Err(NotSetUp)` is a read the stage's own setup refuses (a role without the
    /// grant). Asked only by a request that would launch a run, right before the write that creates it (`crate::admission`). Issue 1329, part c:
    /// while the function's variable `HAMH_STAGE_DEPLOYED` is there, the Lambda reads the harness table item `STAGE#deploy-lock` instead
    /// (`crate::stage_values::DynamoLockItem`, one consistent GetItem): no item is no lock, a table that does not exist is `Err(NotSetUp)`, and
    /// every other failure is `Err(Unavailable)`. Defaults to no lock.
    fn deploy_lock(&self) -> impl Future<Output = Result<Option<DeployLock>, StoreError>> + Send {
        async { Ok(None) }
    }
    /// Issue 1391: the protocol the deploy recorded for the image of worker runtime version `version`, the SSM parameter
    /// `<deployment prefix>/<runtime>-protocol/v<version>` (`crate::pinned_protocol::parameter_name`; `instances` picks the Instances runtime).
    /// Asked only by a message that names a model, for a run pinned to `v<N>` whose Run item records no `imageProtocol`. `Ok(None)` is a
    /// parameter that is not there or holds no protocol version; `Err(Unavailable)` is a read that may pass on a retry; `Err(NotSetUp)` is a
    /// read the stage's own setup refuses (a role without the grant). Defaults to none recorded.
    fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> impl Future<Output = Result<Option<String>, StoreError>> + Send {
        let _ = (instances, version);
        async { Ok(None) }
    }
    /// Issue 1212: the Service Quotas quota `code` of service `bedrock` in `region`, in the stage's own account (`crate::quota`). Asked by a start that would
    /// create a run and by the model list. Defaults to [`crate::quota::QuotaRead::NotAsked`]: an execution client that reads no quota, for which the start
    /// writes no log line and the list leaves the member out.
    fn tpm_quota(
        &self,
        region: &str,
        code: &str,
    ) -> impl Future<Output = crate::quota::QuotaRead> + Send {
        let _ = (region, code);
        async { crate::quota::QuotaRead::NotAsked }
    }
    /// Issue 1283: the use of the tokens-per-minute quota of `model` in `region`, the highest minute of the last `window_min` minutes of the
    /// CloudWatch metric `harness_protocol::limits::TPM_USE_METRIC` (`crate::limits`). Defaults to [`crate::quota::QuotaRead::NotAsked`]: an
    /// execution client that reads no metric, for which the list leaves the member out.
    fn tpm_use(
        &self,
        region: &str,
        model: &str,
        window_min: u32,
    ) -> impl Future<Output = crate::quota::QuotaRead> + Send {
        let _ = (region, model, window_min);
        async { crate::quota::QuotaRead::NotAsked }
    }
    /// Issue 1283: the applied value of the Service Quotas quota `code` of service `service` in the stage's own Region (`crate::limits`).
    /// Defaults to [`crate::quota::QuotaRead::NotAsked`]: the limits answer leaves the limit out.
    fn account_quota(
        &self,
        service: &str,
        code: &str,
    ) -> impl Future<Output = crate::quota::QuotaRead> + Send {
        let _ = (service, code);
        async { crate::quota::QuotaRead::NotAsked }
    }
    /// Review of issue 1283: [`Self::account_quota`] with the unit and the period Service Quotas answered for the quota (`crate::limits` shows
    /// them). Defaults to [`Self::account_quota`] with neither.
    fn account_quota_of(
        &self,
        service: &str,
        code: &str,
    ) -> impl Future<Output = crate::quota::AccountQuota> + Send {
        let read = self.account_quota(service, code);
        async move { read.await.into() }
    }
    /// Issue 1283: the sessions in use in the stage's own account and Region: the highest minute of AgentCore's CloudWatch metric
    /// `harness_protocol::limits::SESSIONS_METRIC` over the last `window_min` minutes (`crate::limits`). Each run that works holds one session.
    /// Defaults to [`crate::quota::QuotaRead::NotAsked`]: an execution client that counts nothing.
    fn sessions_in_use(
        &self,
        window_min: u32,
    ) -> impl Future<Output = crate::quota::QuotaRead> + Send {
        let _ = window_min;
        async { crate::quota::QuotaRead::NotAsked }
    }
    /// Issue 1283: the Region of the stage's own client calls, where the account limits are read. Defaults to `None`.
    fn region(&self) -> Option<String> {
        None
    }
    /// Prompt help: asks the helper model for a clearer wording of `prompt` and waits for the answer. The route has checked the
    /// prompt before it calls this (`crate::prompt_help`). `Ok` is the helper's own answer with its state word; `Err` is a call that did not
    /// come back with one. Defaults to `off`: an execution client without a helper serves no prompt help.
    fn help_prompt(
        &self,
        prompt: &str,
    ) -> impl Future<Output = Result<harness_protocol::api::v1::PromptHelpResponse, StoreError>> + Send
    {
        let _ = prompt;
        async { Ok(crate::prompt_help::off()) }
    }
    /// Issue 569: asks run-session for the synonyms of the tags the runs `run_ids` gained in a tag edit: one asynchronous invoke
    /// (`InvocationType` `Event`) of the op `tag-synonyms` (`crate::tag_synonyms::request_payload`), which nothing waits on. `Ok(false)`
    /// when the stage names no function, so nothing is sent; `Err` is an invoke that did not go through. Defaults to `Ok(false)`.
    fn request_tag_synonyms(
        &self,
        run_ids: &[String],
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        let _ = run_ids;
        async { Ok(false) }
    }
    /// Issue 1145: starts the hold execution `name` of a held run (the stage's `hold` machine, which starts the run machine when the
    /// run's condition holds); a start of a name that already has one, running or closed, is a success. Defaults to a refusal: an
    /// execution client without the hold machine holds no run.
    fn start_hold(
        &self,
        name: &str,
        input: &Value,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (name, input);
        async {
            Err(StoreError::Unavailable(
                "this execution client cannot hold a run".into(),
            ))
        }
    }
    /// Issue 1145: stops the hold execution `name` with `cause`; a name with no hold is a success. Defaults to a success: a client
    /// without the hold machine has no hold to stop.
    fn stop_hold(
        &self,
        name: &str,
        cause: &str,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (name, cause);
        async { Ok(()) }
    }
    /// Issue 1420 (the callback pause): ends the run machine's wait of `token` (the pause of `PauseCheck`) with the error
    /// `error` and `cause` (`SendTaskFailure`). [`PauseEnd::Closed`] is a wait that has ended already (`TaskTimedOut`, `InvalidToken`,
    /// `TaskDoesNotExist`): done. `Err(Unavailable)` is a call that may pass on a retry. Defaults to [`PauseEnd::Closed`]: a client without
    /// the run machine has no wait to end.
    fn end_pause(
        &self,
        token: &str,
        error: &str,
        cause: &str,
    ) -> impl Future<Output = Result<PauseEnd, StoreError>> + Send {
        let _ = (token, error, cause);
        async { Ok(PauseEnd::Closed) }
    }
    /// Stops the `run` execution `name` with `cause`; a name with no execution is a success.
    fn stop(&self, name: &str, cause: &str) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (name, cause);
        async {
            Err(StoreError::Unavailable(
                "this execution client cannot stop a run".into(),
            ))
        }
    }
}

/// The stage's `deployment-digest` and `deployed-source-tree` parameters; either is `None` until
/// the stage's first deploy writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeployedAs {
    pub digest: Option<String>,
    pub source_tree: Option<String>,
    /// Issue 1135: the stage's release label `<prefix>/release-version`, read in the same call; `None` when the
    /// stage holds none. The new run's Run item records the version it makes the stage report ([`crate::direct::backend_version_of`]).
    pub label: Option<String>,
}

/// The stage's deploy lock as SSM holds it, or as the harness table item copies it (issue 1329, part c: `crate::stage_values`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeployLock {
    /// The parameter's text: `key=value` lines (token, holder, identity, route, started, commit, inputs, build and, for a hold that deploys
    /// nothing, `deploys=no`).
    pub value: String,
    /// When SSM wrote the parameter last (`LastModifiedDate`), in Unix seconds; `None` when the answer named no time. The item's
    /// `writtenEpochS` is that same time, read back from SSM by the writer of the copy.
    pub written_epoch_s: Option<i64>,
}

/// How the engine of a run is named in the words an answer carries: the display name of the Run item's engine, the default engine's when the item
/// names none.
pub(crate) fn engine_name_of(run: &harness_protocol::store::RunItem) -> String {
    harness_protocol::common::Engine::or_default(run.engine)
        .display_name()
        .to_string()
}

#[derive(Debug)]
pub struct Deps<S, B, E> {
    pub store: S,
    pub blobs: B,
    pub execution: E,
    pub account: String,
    /// IAM principal ARN patterns (`*` any run of characters) allowed on `/v1/admin/*`.
    pub operators: Vec<String>,
    /// Issue 1396: the stage's controller roles (`CONTROLLER_PRINCIPALS`, from the `controllers` of the account-file entry): IAM role ARNs
    /// of the stage's own account, checked at load by [`crate::lambda::controllers_setting`]. Empty, the default, names none.
    pub controllers: Vec<String>,
    /// The CodeCommit repository names the stage lets an operator allow (`HAMH_REPO_NAMES`, from the `repoNames` of the account-file entry; default `hamh-e2e-*`).
    pub repo_names: RepoNames,
    /// The stage's own default model (`HAMH_DEFAULT_MODEL`, from the `defaultModel` of the account-file entry; issue 1065): `None` serves the list's own default.
    pub default_model: Option<String>,
    /// The stage's own default engine (`HAMH_DEFAULT_ENGINE`, from the `defaultEngine` of the account-file entry; issue 1065): `None` names none, and the
    /// list leaves `defaultEngine` out.
    pub default_engine: Option<harness_protocol::common::Engine>,
    /// The stage's own default model for the second engine:
    /// `None` leaves that engine's rows as the list marks them.
    pub opencode_default_model: Option<String>,
    /// Issue 1319: the stage's setting `HAMH_DELIVERY_WORKFLOW_FILES` (`direct::workflow_files_from_lookup`): `true` lets the delivery of
    /// every repository run of the stage take files under `.github/workflows/`. `false`, the default, leaves it to the run's own member.
    pub workflow_files: bool,
    /// Issue 773: the stage's test-account authority, `TEST_ACCOUNT_AUTHORITY=builders` (`test_account::authority_from_lookup`), set by the
    /// CDK app only for an account-file entry with `testAuthority`. `true` lets an operator's start ask for it with `testAccount: true`;
    /// `false`, the default, answers such a start 422 `test-account-not-served`.
    pub test_authority: bool,
}

impl<S, B, E> Deps<S, B, E> {
    /// Issue 1396: `arn` as the run routes judge it ([`Caller`]): a controller of this stage, or a caller of its own runs.
    pub fn caller<'a>(&'a self, arn: &'a str) -> Caller<'a> {
        Caller::of(arn, &self.controllers)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V1Request {
    pub method: String,
    /// Path from `/v1` on, without the stage.
    pub path: String,
    /// `requestContext.identity.userArn` from API Gateway IAM auth.
    pub caller_arn: Option<String>,
    /// `requestContext.identity.sourceIp`: the client's egress IP, logged on the access line.
    pub source_ip: Option<String>,
    /// Lowercase header names.
    pub headers: BTreeMap<String, String>,
    pub query: BTreeMap<String, String>,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V1Response {
    pub status: u16,
    pub body: String,
    /// The seconds of a `Retry-After` header; `None` sends no such header.
    pub retry_after_s: Option<u32>,
}

pub(crate) type Reply = (V1Response, Vec<String>);

pub(crate) fn json<T: Serialize>(status: u16, v: &T) -> Reply {
    let body = serde_json::to_string(v).unwrap_or_else(|_| "{}".into());
    (
        V1Response {
            status,
            body,
            retry_after_s: None,
        },
        vec![],
    )
}

pub(crate) fn error(status: u16, code: &str, message: &str) -> Reply {
    json(
        status,
        &ApiError {
            code: code.into(),
            message: message.into(),
            request_id: None,
        },
    )
}

/// Issue 1548: the seconds after which a client may ask again when the store refuses reads; `ham` adds up to as many again of its own.
pub(crate) const BUSY_S: u32 = 5;

/// Issue 1548: whether `why`, the text of a store's error, says that the store refuses calls for now.
pub(crate) fn refused(why: &impl std::fmt::Display) -> bool {
    aws_error_text::throttle::told_in(&why.to_string()).is_some()
}

/// 503 for the caller; the store's reason goes to the log only. With a wait when the store refuses calls for now.
pub(crate) fn unavailable(e: &StoreError, retry: &str) -> Reply {
    let why = e.to_string();
    // Issue 1525: a service that asked to slow down is named.
    let slow = aws_error_text::throttle::told_in(&why)
        .map(|said| format!(": {said}"))
        .unwrap_or_default();
    let words = format!("the harness is unavailable{slow}; {retry}");
    let (mut resp, _) = error(503, "unavailable", &words);
    resp.retry_after_s = refused(&why).then_some(BUSY_S);
    (resp, vec![why])
}

/// 422 `compute-not-set-up` for a request that names the Instances machine on a stage whose setup for it is incomplete (the role cannot read the
/// Instances runtime's parameter, for example). It carries no retry words, because `ham` retries every 5xx and a retry cannot help; it says what to
/// do meanwhile. The store's reason goes to the log only.
pub(crate) fn compute_not_set_up(e: &StoreError) -> Reply {
    let (resp, _) = error(
        422,
        "compute-not-set-up",
        "this stage's setup for Instances is incomplete, so it cannot start a run on Instances yet; tell the person who runs the stage, and meanwhile start the run with --compute microvm, or set run.compute to microvm or auto",
    );
    (resp, vec![e.to_string()])
}

pub(crate) fn not_found(what: &str) -> Reply {
    error(404, "not-found", what)
}

fn not_allowed(method: &str) -> Reply {
    error(
        405,
        "method-not-allowed",
        &format!("{method} is not allowed on this route"),
    )
}

/// Protocol 1.84.0: the 422 of a feature this stage declares and does not serve yet (`harness_protocol::planned::not_served`).
fn not_served(what: harness_protocol::planned::NotServed) -> Reply {
    let (code, sentence) = harness_protocol::planned::not_served(what);
    error(harness_protocol::planned::NOT_SERVED_STATUS, code, sentence)
}

/// Protocol 1.84.0: the answer to `GET /v1/runs` with the filter `externalRef`, or `None` for a list without it. A value that
/// breaks the filter's check is a 400 `bad-request`; one that passes it is the 422 `external-ref-not-served`, because this stage stores no
/// ticket key yet and a list that ignored the filter would show every run as one of the ticket's.
fn external_ref_filter(req: &V1Request) -> Option<Reply> {
    let value = req
        .query
        .get(harness_protocol::planned::EXTERNAL_REF_QUERY)?;
    Some(
        match harness_protocol::planned::external_ref_filter_refusal(value) {
            Some(why) => error(400, "bad-request", &why),
            None => not_served(harness_protocol::planned::NotServed::ExternalRefFilter),
        },
    )
}

pub async fn handle<S: Store, B: Blobs, E: Execution>(
    req: V1Request,
    deps: &Deps<S, B, E>,
) -> V1Response {
    handle_logged(req, deps).await.0
}

/// The response plus diagnostics (store and execution failures) for the Lambda to log.
pub async fn handle_logged<S: Store, B: Blobs, E: Execution>(
    req: V1Request,
    deps: &Deps<S, B, E>,
) -> Reply {
    let Some(caller) = req.caller_arn.clone() else {
        return error(403, "forbidden", "the request carries no IAM caller");
    };
    let path = req.path.trim_end_matches('/');
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    let method = req.method.as_str();
    match (segments.as_slice(), method) {
        (["v1", "direct", "runs"], "POST") => {
            crate::direct::start_direct_run(&req, &caller, deps).await
        }
        (["v1", "direct", "runs", "check"], "POST") => {
            crate::direct::check_direct_run(&req, &caller, deps).await
        }
        (["v1", "direct", "models"], "GET") => {
            crate::direct::list_models(
                deps.default_model.as_deref(),
                deps.default_engine,
                deps.opencode_default_model.as_deref(),
                &deps.execution,
                &deps.account,
            )
            .await
        }
        (["v1", "runs"], "GET") => match external_ref_filter(&req) {
            Some(reply) => reply,
            None => crate::run_index::list(&req, &caller, deps).await,
        },
        // Issue 21: the caller's cost totals by run, model and day.
        (["v1", "costs"], "GET") => crate::costs::list(&req, &caller, deps).await,
        (["v1", "decisions"], "GET") => crate::decisions::list(&req, &caller, deps).await,
        // Issue 1283: the account's limits of sessions with the count in use, and the caller's runs a throttled retry holds back.
        (["v1", "limits"], "GET") => crate::limits::list(&req, &caller, deps).await,
        (["v1", "runs", "index"], "POST") => crate::run_index::backfill(&req, &caller, deps).await,
        (["v1", "runs", id], "GET") => get_run(id, &caller, deps).await,
        (["v1", "runs", id, "events"], "GET") => {
            crate::chat_events::read(&req, id, &caller, deps).await
        }
        (["v1", "runs", id, "transcript"], "GET") => {
            crate::transcript::get_transcript(&req, id, &caller, deps).await
        }
        (["v1", "runs", id, "head"], "GET") => crate::head::get_head(id, &caller, deps).await,
        (["v1", "runs", id, "test-report"], "GET") => crate::head::report(id, &caller, deps).await,
        (["v1", "runs", id, "retry"], "POST") => crate::retry::retry(&req, id, &caller, deps).await,
        (["v1", "runs", id, "resume"], "POST") => {
            crate::resume::resume(&req, id, &caller, deps).await
        }
        (["v1", "search"], "GET") => crate::search::get_search(&req, &caller, deps).await,
        (["v1", "tags", "edit"], "POST") => crate::tags::edit(&req, &caller, deps).await,
        (["v1", "tags", "synonyms"], "GET") => crate::tag_synonyms::list(&req, &caller, deps).await,
        (["v1", "prompt-help"], "POST") => crate::prompt_help::help(&req, deps).await,
        (["v1", "runs", id, "snapshot", "download-url"], "POST") => {
            crate::snapshot::download_url(&req, id, &caller, deps).await
        }
        (["v1", "runs", id, "artifacts"], "GET") => artifacts(id, &caller, deps).await,
        (["v1", "runs", id, "artifacts", art, "download-url"], "POST") => {
            download_url(id, art, &caller, deps).await
        }
        (["v1", "runs", id, "watch", "ack"], "POST") => {
            crate::watch_ack::ack(&req, id, &caller, deps).await
        }
        // Issue 763: a reviewer's decision on the run's advisory risk report, and the count of the caller's decisions.
        (["v1", "runs", id, "decision"], "POST") => {
            crate::risk_decision::record(&req, id, &caller, deps).await
        }
        (["v1", "risk", "calibration"], "GET") => {
            crate::risk_decision::calibration(&caller, deps).await
        }
        (["v1", "runs", id, "cancel"], "POST") => {
            let discard = req.query.get("discard").map(String::as_str) == Some("true");
            // Row R43: the client says it knows schedules (`schedule=1`); a cancel of a series run without it is the 409 of an older `ham`.
            let knows_schedules = req
                .query
                .get(harness_protocol::planned::SCHEDULE_QUERY)
                .map(String::as_str)
                == Some(harness_protocol::planned::SCHEDULE_QUERY_VALUE);
            controls::cancel(id, &caller, discard, knows_schedules, deps).await
        }
        (["v1", "runs", id, "input"], "POST") => {
            controls::answer_input(&req, id, &caller, deps).await
        }
        (["v1", "runs", id, "messages"], "POST") => {
            crate::messages::send(&req, id, &caller, deps).await
        }
        (["v1", "runs", id, "messages"], "GET") => crate::messages::list(id, &caller, deps).await,
        (["v1", "runs", id, "messages", message], "GET") => {
            crate::messages::get(id, message, &caller, deps).await
        }
        (["v1", "runs", id, "messages", message, "withdraw"], "POST") => {
            crate::messages::withdraw(id, message, &caller, deps).await
        }
        (["v1", "models"], "GET") => models(),
        (["v1", "repos"], "GET") => list_repos(deps).await,
        (["v1", "admin", "repos"], "POST") => admin_repos(&req, &caller, deps).await,
        // Issue 1361: the operator's read-only view of every run of the stage; every other route keeps per-caller isolation, save for the stage's
        // controller roles on the run routes (issue 1396, `Caller`).
        (["v1", "admin", "runs"], "GET") => admin_list_runs(&req, &caller, deps).await,
        (["v1", "admin", "runs", id], "GET") => admin_get_run(id, &caller, deps).await,
        (["v1", "whoami"], "GET") => json(
            200,
            &WhoAmIResponse {
                principal_arn: caller,
                account: deps.account.clone(),
            },
        ),
        (
            ["v1", "runs"]
            | ["v1", "direct", "runs" | "models"]
            | ["v1", "direct", "runs", "check"]
            | ["v1", "runs", _]
            | [
                "v1",
                "runs",
                _,
                "events" | "artifacts" | "cancel" | "input" | "transcript" | "head" | "retry"
                | "resume" | "test-report",
            ]
            | ["v1", "runs", _, "artifacts", _, "download-url"]
            | ["v1", "runs", _, "snapshot", "download-url"]
            | ["v1", "runs", _, "watch", "ack"]
            | ["v1", "runs", _, "decision"]
            | ["v1", "risk", "calibration"]
            | ["v1", "runs", _, "messages"]
            | ["v1", "runs", _, "messages", _]
            | ["v1", "runs", _, "messages", _, "withdraw"]
            | [
                "v1",
                "models" | "whoami" | "repos" | "search" | "decisions" | "costs",
            ]
            | ["v1", "tags", "edit" | "synonyms"]
            | ["v1", "prompt-help"]
            | ["v1", "admin", "repos" | "runs"]
            | ["v1", "admin", "runs", _],
            _,
        ) => not_allowed(method),
        _ => not_found("no such route"),
    }
}

fn view(i: RepoAllowItem) -> RepoAllowView {
    RepoAllowView {
        target: i.target,
        added_by: i.added_by,
        added_at: i.added_at,
    }
}

/// `GET /v1/repos`: the allowlist `ham doctor` prints, in target order.
async fn list_repos<S: Store, B: Blobs, E: Execution>(deps: &Deps<S, B, E>) -> Reply {
    match deps.store.repo_allow_list().await {
        Ok(mut items) => {
            items.sort_by_key(|a| a.target.to_string());
            json(
                200,
                &ListReposResponse {
                    repos: items.into_iter().map(view).collect(),
                },
            )
        }
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `*` matches any run of characters; everything else is literal.
/// Whether `arn` matches an `OPERATOR_PRINCIPALS` pattern (`*` matches any run of characters).
pub fn principal_matches(pattern: &str, arn: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if parts.len() == 1 {
        return pattern == arn;
    }
    if arn.len() < first.len() + last.len() || !arn.starts_with(first) || !arn.ends_with(last) {
        return false;
    }
    let mut rest = &arn[first.len()..arn.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// Whether the stage serves the CodeCommit repository `name` under its repository-name rule, as the repo-gateway decides it (`delivery::checks::codecommit_name_in`):
/// a name the rule covers, a name of the earlier prefix under a rule that lists the default entry, or a name `--new-repo` makes (`hamh-e2e-new-<yyyymmdd>`,
/// `hamh-e2e-ntier-<kind>-<yyyymmdd>`, the exact forms of [`harness_protocol::target::new_repo_refusal`]) under every rule. The start ([`crate::direct`],
/// issue 1164) and `ham-admin repos allow` ([`allow_refusal`], issue 1184) both ask it, so the command a start's refusal names takes the name.
pub(crate) fn repo_name_covered(names: &RepoNames, name: &str) -> bool {
    names.allows(name)
        || names.allows_earlier_name(EARLIER_DEFAULT_PREFIX, name) // COMPAT-CAH-DATA
        || harness_protocol::target::new_repo_refusal(name).is_none()
}

/// What `repo-gateway` would refuse about an entry, as the exact reason. A `cc:` name has to be covered as [`repo_name_covered`] says (the stage's
/// repository-name rule; a rule that lists the default entry also covers a repository made under the earlier names; a name `--new-repo` makes is covered
/// under every rule): the operator decides which other repositories are allowed. A review-record member that an older client still sends is not read.
fn allow_refusal(r: &RepoAdminRequest, names: &RepoNames) -> Option<String> {
    match &r.target {
        RepoTarget::CodeCommit { name } if !repo_name_covered(names, name) => {
            Some(names.refusal(name))
        }
        _ => None,
    }
}

/// Whether an `OPERATOR_PRINCIPALS` pattern covers `caller`: the one match of the `/v1/admin/` routes ([`operator_refusal`]) and of a start
/// that asks for the stage's test-account access.
pub(crate) fn is_operator<S, B, E>(caller: &str, deps: &Deps<S, B, E>) -> bool {
    deps.operators.iter().any(|p| principal_matches(p, caller))
}

/// The 403 `not-an-operator` for a caller that no `OPERATOR_PRINCIPALS` pattern covers, or `None` for an operator. `command` names the
/// `ham-admin` command in the refusal. Every `/v1/admin/` route asks it before it reads or writes anything.
fn operator_refusal<S, B, E>(command: &str, caller: &str, deps: &Deps<S, B, E>) -> Option<Reply> {
    if is_operator(caller, deps) {
        return None;
    }
    Some(error(
        403,
        "not-an-operator",
        &format!(
            "ham-admin {command} needs an operator principal ({}); the caller is {caller}",
            deps.operators.join(", ")
        ),
    ))
}

/// `GET /v1/admin/runs` (`ham-admin runs list`, issue 1361): one page of the runs of every owner of the stage, each row with its owner, for
/// operator principals only. Read-only. The page comes from one Scan of index GSI1 in the store's own order, not by time: the client
/// follows every page and sorts. `nextToken` is bound to the caller, as on `GET /v1/runs`.
async fn admin_list_runs<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    if let Some(refused) = operator_refusal("runs", caller, deps) {
        return refused;
    }
    let token = req.query.get("nextToken").map(String::as_str);
    match deps.store.scan_runs(caller, token).await {
        Ok((runs, next_token)) => json(
            200,
            &ListRunsResponse {
                runs: runs.into_iter().map(run_summary).collect(),
                next_token,
            },
        ),
        Err(StoreError::BadCursor) => error(400, "bad-request", "nextToken is not valid"),
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `GET /v1/admin/runs/{runId}` (`ham-admin runs show`, issue 1361): the `RunDetail` that `GET /v1/runs/{runId}` gives the run's owner, for
/// operator principals only, whoever owns the run. Read-only: the run's writes stay with its owner. A malformed or unknown id is 404.
async fn admin_get_run<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    if let Some(refused) = operator_refusal("runs", caller, deps) {
        return refused;
    }
    if !is_ulid(run_id) {
        return not_found(&format!("no run {run_id}"));
    }
    match deps.store.get_run(run_id).await {
        Ok(Some(run)) => run_detail(run_id, run, deps).await,
        Ok(None) => not_found(&format!("no run {run_id}")),
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `POST /v1/admin/repos` (`ham-admin repos allow|deny`): operator principals only.
async fn admin_repos<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    if let Some(refused) = operator_refusal("repos", caller, deps) {
        return refused;
    }
    let r: RepoAdminRequest = match parse_body("RepoAdminRequest", &req.body) {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    match r.action {
        RepoAdminAction::Allow => {
            if let Some(reason) = allow_refusal(&r, &deps.repo_names) {
                return error(422, "refused", &reason);
            }
            let item = RepoAllowItem {
                target: r.target.clone(),
                added_by: caller.to_string(),
                added_at: now_rfc3339(),
            };
            if let Err(e) = deps.store.repo_allow_put(&item).await {
                return unavailable(&e, "retry");
            }
            json(
                200,
                &RepoAdminResponse {
                    action: r.action,
                    target: r.target,
                    entry: Some(view(item)),
                },
            )
        }
        RepoAdminAction::Deny => {
            if let Err(e) = deps.store.repo_allow_delete(&r.target).await {
                return unavailable(&e, "retry");
            }
            json(
                200,
                &RepoAdminResponse {
                    action: r.action,
                    target: r.target,
                    entry: None,
                },
            )
        }
    }
}

/// 1-128 visible ASCII characters (the OpenAPI `Idempotency-Key` pattern).
pub(crate) fn valid_idempotency_key(k: &str) -> bool {
    (1..=128).contains(&k.len()) && k.bytes().all(|b| (b'!'..=b'~').contains(&b))
}

/// The `GET /v1/runs` summary of a Run item (the reaper's `aborted` included).
pub fn run_summary(run: RunItem) -> RunSummary {
    // Issue 1420: the pause the run waits in before a new session, while it is active with no cancel recorded; never the token.
    let pause = run
        .pause_wait
        .as_deref()
        .filter(|_| run.status == harness_protocol::goal::GoalStatus::Active)
        .filter(|_| run.cancel_requested_at.is_none())
        .map(|p| harness_protocol::api::v1::RunPause {
            session: p.session,
            ends_at: p.ends_at.clone(),
        });
    // A recorded cancel is shown while the run is `active`; on a run that has ended it is history.
    let cancel_requested_at = run
        .cancel_requested_at
        .filter(|_| run.status == harness_protocol::goal::GoalStatus::Active);
    // Issue 1145: the condition of a held run, while the item holds it. Only the write that launches the run takes it off, so on a run
    // that has ended it says that the run never started. A run the stage queued for its update holds the time of its request,
    // which is shown like any condition; an empty condition (the form of an earlier build of that change) is left out, because an older
    // client reads `startWhen` strictly. `updateWaitSince` says that the run waits for the update.
    let held = run.start_when.is_some();
    let start_when = run
        .start_when
        .filter(|w| w.at.is_some() || w.after_run.is_some());
    RunSummary {
        pause,
        // Set by the routes that read the run's Agent item.
        session_silent_since: None,
        // Issue 1350: set by the routes that read the tail of the run's session events.
        progress: None,
        start_when,
        // Like the condition, only while the run is held; the Run item keeps the record after the launch.
        update_wait_since: run.update_wait.filter(|_| held).map(|w| w.since),
        cancel_requested_at,
        run_id: run.run_id,
        status: run.status,
        phase: run.phase,
        target: run.target,
        created_at: run.created_at,
        owner_principal_arn: run.owner_principal_arn,
        kind: None,
        aborted: run.aborted,
        needs_input: None,
        answered_input: None,
        continue_from: run.continue_from,
        // Issue 1396: the controller that started the run from another owner's run, as the Run item stores it.
        acting_principal_arn: run.acting_principal_arn,
        // Why a paused or stalled run stopped and how it can go on: the session (slice) the run is in or ended in.
        status_reason: run.status_reason,
        resume_mode: run.resume_mode,
        session: run.slice,
        // Issue 1157: the files the run was started with that ham uploaded, so a client can leave a retry or a resume the service refuses.
        uploads: run.uploads,
        // The engine the run is on, left out for the default engine, so the answer about such a run is the one it always was.
        engine: run
            .engine
            .filter(|e| *e != harness_protocol::common::Engine::DEFAULT),
        // Issue 1114: the branch the run started from, as its request named it.
        base_ref: run.base_ref,
        // Issue 1365: the commit the run's request required the branch tip to be.
        required_base_sha: run.required_base_sha,
        // Issue 1399: the inputs of the run's start that `ham continue` carries, as the Run item holds them (absent before 1.90.0).
        start_inputs: run.start_inputs,
        // Issue 1245: the watch session the run joined and what its readers acknowledged; both left out for a run without a session.
        watch_session: run.watch_session,
        watch_acks: run.watch_acks,
        // Protocol 1.84.0: the person's tags of the start, from the Run item. No start of this stage stores a schedule or a ticket (the
        // start refuses those members with 422), so they are empty; the scheduler and the ticket index carry them from the Run item.
        start_tags: run.start_tags,
        schedule: run.schedule,
        scheduled_from: run.scheduled_from,
        external_ref: run.external_ref,
        // Issue 1335: set by the routes that read the run's Turn items, for an active run.
        usage: None,
        // Issue 1413: why the repository part of a delivered run failed, as finalize wrote it on the Run item.
        delivery_problem: run.delivery_problem,
    }
}

/// Issue 1396: the caller of a request as the run routes judge it: its principal ARN (`requestContext.identity.userArn`) and, when the
/// stage names its role in `CONTROLLER_PRINCIPALS` ([`controller_of`]), that role ARN. A controller may use every run route on any run of
/// the stage; any other caller only on its own runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller<'a> {
    pub arn: &'a str,
    pub controller: Option<&'a str>,
}

impl<'a> Caller<'a> {
    /// The caller `arn` of the stage whose controller roles are `controllers`.
    pub fn of(arn: &'a str, controllers: &'a [String]) -> Self {
        Caller {
            arn,
            controller: controller_of(controllers, arn),
        }
    }

    /// Whether this caller may use the run routes of a run of `owner`: its own, or any run for a controller.
    pub fn may_use(&self, owner: &str) -> bool {
        owner == self.arn || self.controller.is_some()
    }

    /// The `actingPrincipalArn` of what this caller writes on a run of `owner`: the caller's ARN when it is a controller acting on another
    /// owner's run, `None` for the run owner's action.
    pub fn acting_on(&self, owner: &str) -> Option<String> {
        self.controller
            .filter(|_| owner != self.arn)
            .map(|_| self.arn.to_string())
    }

    /// The one log line of a write this caller made on `run` of another owner (issue 1396), `None` for the run owner's write: the route,
    /// the run, its owner, the acting role and the caller's session. It names no prompt, message or tag text.
    pub fn write_line(&self, route: &str, run: &RunItem) -> Option<String> {
        self.line_for(route, &run.run_id, &run.owner_principal_arn)
    }

    /// [`Caller::write_line`] for the run `run_id` of `owner`.
    pub fn line_for(&self, route: &str, run_id: &str, owner: &str) -> Option<String> {
        let role = self.controller.filter(|_| owner != self.arn)?;
        Some(format!(
            "controller write: {route} on run {run_id} of {owner}, acting role {role} (caller {})",
            self.arn
        ))
    }
}

/// Issue 1396: `reply` with the log line of a controller's write on `run` ([`Caller::write_line`]) when the write succeeded (a 2xx) and
/// the run is another owner's; any other reply as it is. Each write route that a controller may use on another owner's run ends here.
pub(crate) fn with_write_line(
    reply: Reply,
    caller: Caller<'_>,
    route: &str,
    run: &RunItem,
) -> Reply {
    with_write_line_of(reply, caller, route, &run.run_id, &run.owner_principal_arn)
}

/// [`with_write_line`] for the run `run_id` of `owner`.
pub(crate) fn with_write_line_of(
    reply: Reply,
    caller: Caller<'_>,
    route: &str,
    run_id: &str,
    owner: &str,
) -> Reply {
    let (resp, mut logs) = reply;
    if (200..300).contains(&resp.status)
        && let Some(line) = caller.line_for(route, run_id, owner)
    {
        logs.push(line);
    }
    (resp, logs)
}

/// Issue 1396: the role of `controllers` (role ARNs of the stage's account, `arn:aws:iam::<account>:role/<name>` or `.../role/<path>/<name>`)
/// that `arn` is a session of: `arn:aws:sts::<account>:assumed-role/<name>/<session>`, the same account and the same role name (the
/// session's ARN carries no path). A role's name is unique in its account whatever its path. Any other caller (a user, another role, another
/// account) is none.
pub fn controller_of<'a>(controllers: &'a [String], arn: &str) -> Option<&'a str> {
    let rest = arn.strip_prefix("arn:aws:sts::")?;
    let (account, rest) = rest.split_once(":assumed-role/")?;
    let (name, session) = rest.split_once('/')?;
    if name.is_empty() || session.is_empty() {
        return None;
    }
    controllers
        .iter()
        .find(|c| {
            c.strip_prefix("arn:aws:iam::")
                .and_then(|r| r.split_once(":role/"))
                .is_some_and(|(a, path)| a == account && path.rsplit('/').next() == Some(name))
        })
        .map(String::as_str)
}

/// The run if it exists and the caller may use it: its owner's, or (issue 1396) any run for a controller of the stage; another caller's run
/// reads as absent.
pub(crate) async fn owned<S: Store>(
    store: &S,
    run_id: &str,
    caller: Caller<'_>,
) -> Result<Option<RunItem>, StoreError> {
    if !is_ulid(run_id) {
        return Ok(None);
    }
    Ok(store
        .get_run(run_id)
        .await?
        .filter(|r| caller.may_use(&r.owner_principal_arn)))
}

async fn get_run<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = match owned(&deps.store, run_id, deps.caller(caller)).await {
        Ok(Some(run)) => run,
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, "retry"),
    };
    run_detail(run_id, run, deps).await
}

/// The `RunDetail` of a run already read: what `GET /v1/runs/{runId}` answers its owner and `GET /v1/admin/runs/{runId}` an operator
/// (issue 1361), from one place so the two bodies cannot drift.
async fn run_detail<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    run: RunItem,
    deps: &Deps<S, B, E>,
) -> Reply {
    let goal = match deps.store.get_root_goal(run_id).await {
        Ok(g) => g,
        Err(e) => return unavailable(&e, "retry"),
    };
    let usage = match deps.store.run_usage(run_id).await {
        Ok(u) => u,
        Err(e) => return unavailable(&e, "retry"),
    };
    let (objective, mut logs) = match &goal {
        Some(g) => {
            let (text, note) = full_objective(run_id, &run.prompt_sha256, &g.objective, deps).await;
            (Some(text), note.into_iter().collect::<Vec<String>>())
        }
        None => (None, Vec::new()),
    };
    let cost = crate::cost::run_cost(
        &usage.agents,
        &usage.turns,
        &usage.answered,
        crate::cost::pinned(),
    );
    let item = deps
        .store
        .run_index_item(&run.owner_principal_arn, &run.created_at, run_id)
        .await;
    let budget = run.budget;
    // The root goal's counter is the old line's budget counter; a direct run never moves it, so the tokens its turns reported (the sum of
    // the lines of `cost`) are the honest number. The larger of the two is shown, so a run that has both reads the same as before.
    let tokens_used = goal
        .as_ref()
        .map_or(0, |g| g.tokens_used)
        .max(crate::cost::total_tokens(cost.as_ref()));
    let mut detail = RunDetail {
        summary: run_summary(run),
        objective,
        budget,
        tokens_used,
        // Review of issue 21: the least the run can cost. A `long-context` line holds the most; the client shows both ends.
        cost_usd: cost.as_ref().map_or(0.0, crate::cost::total_low_usd),
        links: RunLinks::default(),
        cost: cost.map(Box::new),
        // Issue 763: filled below, once the prompt is settled.
        risk_decisions: None,
    };
    // Issue 1245: the open question of an active run (`needsInput`), as the run list fills it, from a tail read of the direct agent's
    // events: a watch of a session reads each run by this route. A failed read leaves it out. Whether the service finds the run's
    // session silent, by its heartbeats alone (the run list also asks for no event in that time); a run that waits for the user's answer is not.
    // Issue 1548: what the run's row of the list says beside the summary, so a reader of one run needs no list. Sent empty when that is nothing
    // (a run without an item, or an item that could not be read): a client that gets no `row` reads the list.
    let item = item.unwrap_or_else(|e| {
        logs.push(format!("run index of {run_id}: {e}"));
        None
    });
    let mut row = RowFacts::of(RunRow::new(detail.summary.clone(), item.as_ref()));
    if detail.summary.status == harness_protocol::goal::GoalStatus::Active {
        // Issue 1335: the run's tokens so far, from the Turn items this route already read.
        detail.summary.usage = crate::cost::counted_sum(&usage.turns).map(Box::new);
        let tail = crate::input::active_tail(&deps.store, run_id, true).await;
        let failed = match tail {
            Ok(tail) => {
                crate::run_index::mark_active(&mut detail.summary, &mut row.last_activity, tail);
                None
            }
            Err(e) => Some(e),
        };
        let silent = crate::run_index::session_silent_since(
            &detail.summary,
            crate::run_index::direct_of(&usage.agents),
            crate::input::unix_now(),
        );
        match failed {
            None => detail.summary.session_silent_since = silent,
            // The failure is logged for a run whose session the service would call silent, the one case the read decides.
            Some(e) if silent.is_some() => logs.push(format!("session of run {run_id}: {e}")),
            Some(_) => {}
        }
    }
    // The reply is one Lambda reply (6 MiB): a whole prompt read from the stored request must leave it room; otherwise the stored head stays.
    if !detail_fits_a_reply(&detail) {
        detail.objective = goal.as_ref().map(|g| g.objective.clone());
        logs.push(format!(
            "run {run_id}: the whole prompt does not fit one reply; the stored head is returned"
        ));
    }
    // Issue 763: the people's decisions on the run's risk report, newest first, in the room the reply has left; a run without any has
    // no such member.
    detail.risk_decisions = crate::risk_decision::history_of(&deps.store, run_id, &mut logs).await;
    crate::risk_decision::fit(&mut detail);
    let (resp, mut more) = json(
        200,
        &RunDetailRow {
            detail,
            row: Some(row),
        },
    );
    more.extend(logs);
    (resp, more)
}

/// Whether the serialized `detail` fits one reply of the Lambda that serves the front door: its size as the proxy's reply holds it (the body is one
/// JSON string there, as in a request) is at most [`harness_protocol::direct::MAX_REQUEST_BYTES`].
pub fn detail_fits_a_reply(detail: &RunDetail) -> bool {
    serde_json::to_vec(detail).is_ok_and(|b| {
        harness_protocol::direct::event_body_bytes(&b)
            <= harness_protocol::direct::MAX_REQUEST_BYTES
    })
}

/// The prompt of a run for `GET /v1/runs/{id}`, and a line for the log when the whole prompt could not be given. The root Goal item holds at most
/// [`OBJECTIVE_ITEM_MAX_BYTES`] of it, cut back at most 3 bytes to a character boundary: a stored text shorter than that cannot be a cut head and is
/// returned as it is, without a read. A text that may be a cut head is compared with the prompt's SHA-256 (the Run item keeps it); when it differs,
/// the whole prompt is read from the stored request and returned if it hashes the same. The stored head stays when the request cannot be read.
async fn full_objective<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    prompt_sha256: &str,
    stored: &str,
    deps: &Deps<S, B, E>,
) -> (String, Option<String>) {
    if stored.len() + 4 <= OBJECTIVE_ITEM_MAX_BYTES
        || crate::ids::sha256_hex(stored.as_bytes()) == prompt_sha256
    {
        return (stored.to_string(), None);
    }
    /// The one member of the stored request that is read: the rules, skills and attachments beside it are skipped.
    #[derive(serde::Deserialize)]
    struct PromptOnly {
        prompt: String,
    }
    let head = |why: &str| {
        (
            stored.to_string(),
            Some(format!(
                "run {run_id}: the whole prompt was not read ({why}); the stored head is returned"
            )),
        )
    };
    let key = harness_protocol::store::s3::request_key(run_id);
    let max = harness_protocol::direct::PLATFORM_REQUEST_BYTES as u64 + 1024 * 1024;
    let object = match deps.blobs.read_prefix(&key, max).await {
        Ok(Some(o)) => o,
        Ok(None) => return head("the stored request is absent"),
        Err(_) => return head("the stored request could not be read"),
    };
    if object.size > object.bytes.len() as u64 {
        return head("the stored request is larger than the route reads");
    }
    match serde_json::from_slice::<PromptOnly>(&object.bytes) {
        Ok(request) if crate::ids::sha256_hex(request.prompt.as_bytes()) == prompt_sha256 => {
            (request.prompt, None)
        }
        Ok(_) => head("the stored prompt is not the prompt of the run"),
        Err(_) => head("the stored request is not a request"),
    }
}

async fn artifacts<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    match owned(&deps.store, run_id, deps.caller(caller)).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, "retry"),
    }
    match deps.store.list_artifacts(run_id).await {
        Ok(mut items) => {
            items.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
            let artifacts = items
                .into_iter()
                .map(|a| ArtifactView {
                    artifact_id: a.artifact_id,
                    kind: a.kind,
                    s3_uri: a.s3_uri,
                    sha256: a.sha256,
                    size_bytes: a.size_bytes,
                })
                .collect();
            json(200, &ListArtifactsResponse { artifacts })
        }
        Err(e) => unavailable(&e, "retry"),
    }
}

/// 1-128 characters from the ULID and key-safe set; anything else cannot name an artifact.
fn valid_item_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The object key of `s3_uri` when it lies in `bucket` under `runs/<runId>/`.
fn downloadable_key<'a>(s3_uri: &'a str, bucket: &str, run_id: &str) -> Option<&'a str> {
    let (b, key) = s3_uri.strip_prefix("s3://")?.split_once('/')?;
    let run_prefix = format!("runs/{run_id}/");
    let ok = b == bucket && key.len() > run_prefix.len() && key.starts_with(&run_prefix);
    ok.then_some(key)
}

/// A presigned GET of one artifact. It writes nothing, so it needs no Idempotency-Key.
async fn download_url<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    artifact_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    match owned(&deps.store, run_id, deps.caller(caller)).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, "retry"),
    }
    let missing = || not_found(&format!("no artifact {artifact_id} in run {run_id}"));
    if !valid_item_id(artifact_id) {
        return missing();
    }
    let artifact = match deps.store.get_artifact(run_id, artifact_id).await {
        Ok(Some(a)) => a,
        Ok(None) => return missing(),
        Err(e) => return unavailable(&e, "retry"),
    };
    let Some(key) = downloadable_key(&artifact.s3_uri, deps.blobs.bucket(), run_id) else {
        let (resp, _) = missing();
        return (
            resp,
            vec![format!(
                "artifact {artifact_id} of run {run_id} is outside runs/{run_id}/ in the artifacts \
                 bucket; not presigned"
            )],
        );
    };
    match deps.blobs.presign_get(key, DOWNLOAD_URL_TTL).await {
        Ok(url) => json(200, &url),
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `GET /v1/models`: the models of `engine/catalog/models.json` as catalog rows, read from no table (`ham doctor` reads it).
fn models() -> Reply {
    json(200, &crate::direct_models::models_response())
}
