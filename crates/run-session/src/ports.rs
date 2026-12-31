//! What the ops need from AWS, as traits. [`crate::aws`] implements them over DynamoDB, KMS, S3, AgentCore and
//! CodeArtifact; the tests implement them in memory.

use crate::error::RunSessionError;
use dispatcher::endpoints::{EndpointState, Pin};
use ham_core::runtag::dynamo::Answered;
use ham_core::runtag::edit::TagState;
use ham_core::runtag::vocab::VocabItem;
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{AgentItem, GoalItem, RunItem, TurnItem};
use std::future::Future;
use worker_api::handler::TokenContext;

pub type Res<T> = Result<T, RunSessionError>;

pub trait Store: Send + Sync {
    fn get_run(&self, run_id: &str) -> impl Future<Output = Res<Option<RunItem>>> + Send;
    fn get_root_goal(&self, run_id: &str) -> impl Future<Output = Res<Option<GoalItem>>> + Send;
    /// `requestSha256` of the run's `run.created` event (the oldest harness event of the run), `None` when it has none.
    fn run_created_request_sha256(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Res<Option<String>>> + Send;
    /// The console link of the pull request the run opened: the `url` of its `delivery.pr` event, `None` when it opened none. A follow-up
    /// run hands it to the repo-gateway, which reads the pull request, aims the new one and links the two.
    fn delivery_pr_url(&self, run_id: &str) -> impl Future<Output = Res<Option<String>>> + Send;
    /// Issue 1213: the payload of the newest `run.completed` the harness wrote for the run (its status, outcome, label and detail), `None`
    /// when it has none yet. A held run that waits for the run reads the outcome here, never from a model's text.
    fn run_completed(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Res<Option<harness_protocol::orchestration::RunCompletedPayload>>> + Send;
    /// Issue 1515: the reason of the newest `goal.blocked` the harness wrote for the run; `None` without one. An op that finishes the block of a
    /// run another op began says the same reason.
    fn blocked_reason(&self, run_id: &str) -> impl Future<Output = Res<Option<String>>> + Send;
    fn get_agent(
        &self,
        run_id: &str,
        agent_id: &str,
    ) -> impl Future<Output = Res<Option<AgentItem>>> + Send;
    /// Writes the Agent item unless one exists: the item is bound once per run (its nonce hash is the running agentd's), and
    /// a retry must not reset what worker-api has recorded on it since (status, heartbeat, a revoked binding).
    fn put_agent(&self, agent: &AgentItem) -> impl Future<Output = Res<()>> + Send;
    /// Moves the Agent item to the next slice. `next` is the whole new item (its generation and session generation, session id, refresh
    /// nonce binding and `nonce_ciphertext`); the write is conditional on the stored item still being at `from_generation` with `from_version`, so
    /// a slice that lost a race writes nothing. `true`: written. `false`: the item is not as read (another attempt rotated it, or worker-api wrote to
    /// it); the caller reads it again.
    fn rotate_agent(
        &self,
        next: &AgentItem,
        from_generation: u32,
        from_version: u64,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Fences session generation `generation` of the agent, so its worker can no longer act on the run: one write sets
    /// `fencedGeneration`, revokes the credential refresh and raises the version, and holds only while the item is still at that
    /// generation. `true`: the generation is fenced (also when it was fenced before). `false`: the item is at another generation, has no
    /// credential binding or does not exist, and nothing was written.
    fn fence_agent(
        &self,
        run_id: &str,
        agent_id: &str,
        generation: u32,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Names the read-back copy the run goes on from on the Run item (`recoveredCopy`). Written only while the item names none or
    /// one of an earlier session, so the reference never moves back; a repeat, and a write that a later reference stops, are fine.
    fn set_recovered_copy(
        &self,
        run_id: &str,
        copy: &harness_protocol::store::RecoveredCopyRef,
    ) -> impl Future<Output = Res<()>> + Send;
    /// Records the run's last slice on the Run item. Only raises the number; a repeat is harmless.
    fn set_run_slice(&self, run_id: &str, slice: u32) -> impl Future<Output = Res<()>> + Send;
    /// Issue 1420: stores `pause` on the Run item (`pauseWait`), only while the run is `active` and no cancel is recorded; it replaces a
    /// pause stored before (a retry of the task, with a new token). `false`: the condition failed and nothing was written. A store that
    /// cannot write it reports itself unavailable, and the machine waits the pause in its Wait state.
    fn set_pause_wait(
        &self,
        run_id: &str,
        pause: &harness_protocol::store::PauseWait,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run_id, pause);
        async {
            Err(RunSessionError::Unavailable(
                "this store cannot record a pause".into(),
            ))
        }
    }
    /// Issue 1420: removes the Run item's `pauseWait` when it names the pause before session `session`; a pause of another session (the
    /// one that follows) stays. A store without pauses has nothing to remove.
    fn clear_pause_wait(&self, run_id: &str, session: u32) -> impl Future<Output = Res<()>> + Send {
        let _ = (run_id, session);
        async { Ok(()) }
    }
    /// Claims one of the stage's Instances slots for `run_id`: `true` when the run holds one now (it had one, or there was room under
    /// `max`), `false` when `max` runs hold theirs. A repeat for the same run is `true` and counts once. A store with no count claims nothing and
    /// always answers yes.
    fn claim_instances_slot(
        &self,
        run_id: &str,
        max: u32,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run_id, max);
        async { Ok(true) }
    }
    /// Gives the run's Instances slot back; a run that holds none is fine, so a repeat is harmless.
    fn release_instances_slot(&self, run_id: &str) -> impl Future<Output = Res<()>> + Send {
        let _ = run_id;
        async { Ok(()) }
    }
    /// The run's session is over: marks the Agent item `stopped` and revokes its credential binding, so the next
    /// `/internal/creds` refresh is refused. Repeating it is harmless; an agent that is gone or unbound is fine.
    fn end_agent(&self, run_id: &str, agent_id: &str) -> impl Future<Output = Res<()>> + Send;
    /// The run takes no more messages of the user and the open ones end: what is pending or held ends `rejected`
    /// (`run-sealed`), a message agentd holds in `dispatching` becomes `delivery-unknown`, and a delivered one is left as it is. Repeating it
    /// is harmless. A store without a message ledger has nothing to close.
    fn close_messages(&self, _run_id: &str) -> impl Future<Output = Res<()>> + Send {
        async { Ok(()) }
    }
    /// Issue 1507: the incarnation of agentd that holds the run's messages now (`Ledger::worker`).
    fn message_worker(&self, _run_id: &str) -> impl Future<Output = Res<Option<String>>> + Send {
        async { Ok(None) }
    }
    /// Issue 1507: a later session of the run is about to start (`Ledger::next_session`): the worker of the session before is retired, what
    /// waits goes to the next one, and a seal of a session before is opened while the run is active and not cancelled. `seen` is the
    /// worker that [`Self::message_worker`] named before the caller read that the session has not started.
    fn next_session_messages(
        &self,
        _run_id: &str,
        _seen: Option<&str>,
    ) -> impl Future<Output = Res<message_ledger::NextSession>> + Send {
        async {
            Ok(message_ledger::NextSession::Ready {
                opened: false,
                waiting: Vec::new(),
                delivery_unknown: 0,
            })
        }
    }
    /// Issue 1507: hands the model switch of message `message_id` out once more, when it has one that a worker took already.
    fn rearm_switch(
        &self,
        _run_id: &str,
        _message_id: &str,
    ) -> impl Future<Output = Res<()>> + Send {
        async { Ok(()) }
    }
    /// Issues 1507, 1510 and 1525: what the end of the run says of each message no engine is known to have got
    /// ([`crate::messages::undelivered`]), in the order they were admitted.
    fn sealed_messages(
        &self,
        _run_id: &str,
    ) -> impl Future<Output = Res<Vec<harness_protocol::direct::DirectObservation>>> + Send {
        async { Ok(Vec::new()) }
    }
    fn get_turn(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
    ) -> impl Future<Output = Res<Option<TurnItem>>> + Send;
    /// Writes the Turn item unless one exists; `false` when it existed.
    fn create_turn(&self, turn: &TurnItem) -> impl Future<Output = Res<bool>> + Send;
    /// Replaces the encrypted task token of an existing Turn item: a retried `waitForTaskToken` state holds a new token,
    /// and worker-api completes whichever the Turn item holds.
    fn replace_turn_token(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
        ciphertext: &str,
    ) -> impl Future<Output = Res<()>> + Send;
    /// Issue 1527: the encrypted task token of the state that waits for the report of session `n`, on its Turn item; a retry's replaces it.
    fn set_report_token(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
        ciphertext: &str,
    ) -> impl Future<Output = Res<()>> + Send;
    fn mark_turn_invoked(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
    ) -> impl Future<Output = Res<()>> + Send;
    /// Sets the Run item's python runtime pin unless it has an endpoint; returns the stored pin. Issue 1247: `protocol`, the protocol
    /// version of the pinned version's image when the deploy recorded it, is written in the same conditional write (`imageProtocol`).
    fn pin_runtime(
        &self,
        run_id: &str,
        pin: &Pin,
        protocol: Option<&str>,
    ) -> impl Future<Output = Res<Pin>> + Send;
    /// Issue 1247: writes the Run item's image protocol while its pin is still `endpoint` (a `live` or `DEFAULT` pin, whose image is the one
    /// this session gets). A pin that moved meanwhile is left alone.
    fn set_image_protocol(
        &self,
        run_id: &str,
        endpoint: &str,
        protocol: &str,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (run_id, endpoint, protocol);
        async { Ok(()) }
    }
    /// Issue 1247: the image protocol the Run item records (`imageProtocol`); `None` for a run pinned before the member, or none.
    fn image_protocol_of_run(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Res<Option<String>>> + Send {
        let _ = run_id;
        async { Ok(None) }
    }
    /// Replaces the Run item's pin while it is still `from`
    /// and takes off the image protocol recorded beside it; returns the stored pin, another attempt's when
    /// it replaced `from` first.
    fn repin_runtime(
        &self,
        run_id: &str,
        from: &str,
        pin: &Pin,
    ) -> impl Future<Output = Res<Pin>> + Send;
    /// Sets the Run item's `phase` (no version change, as the dispatcher's pin).
    fn set_run_phase(&self, run_id: &str, phase: GoalPhase)
    -> impl Future<Output = Res<()>> + Send;
    /// Sets the Run item's `phase` only while the run is `active` (no version change); `false` when it is not, a discard that landed after the
    /// caller's last read included.
    fn set_active_run_phase(
        &self,
        run_id: &str,
        phase: GoalPhase,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1395: the reason of a run that waits at planning for CodeCommit (`Some`: `statusReason` is set) or that no longer waits
    /// (`None`: it is taken off), only while the run is `active`; no version moves. `false` when the run is not active.
    fn set_planning_wait(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1395 part two: takes a wait's reason off a run whose execution ended, whatever its status (a cancel or a discard writes
    /// `cleared` and leaves the reason): `statusReason` is removed only while it still starts with `throttled: `, so a reason another
    /// writer put there stays; no version moves. `false` when the item holds no such reason.
    fn drop_wait_reason(&self, run_id: &str) -> impl Future<Output = Res<bool>> + Send;
    /// Moves the Run item and the root Goal from `run.status` to `to` and publishes `events`, in one write (issue 1515: the events of the
    /// delivery and `goal.status`, the last of them); `false` when the run no longer shows `run.status`: nothing is written.
    fn set_run_status(
        &self,
        run: &RunItem,
        to: GoalStatus,
        events: &[Envelope],
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1145: the one write that launches a held run: the Run item's start condition comes off, and its version moves, only while the
    /// run is `active` and holds one; `false` when it no longer does (a cancel came first). A cancel competes with this write.
    /// Records once that a held run waits for the stage's update (its own condition came true while a deploy held the stage):
    /// `updateWait` with `since`, only while the run is `active`, holds a start condition and has no `updateWait` yet; the version moves.
    /// `false` when the run no longer qualifies. Defaults to `false`: a store that cannot record it leaves the run's listing as it was.
    fn mark_update_wait(
        &self,
        run: &RunItem,
        since: &str,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, since);
        async { Ok(false) }
    }
    /// Issue 1413: writes why the repository part of the run's delivery failed (`deliveryProblem`) onto the Run item while the run is still
    /// in `run.status`, the status it was read in; the version moves. `false` when the status had moved already (a retry of a finalize whose
    /// first attempt wrote the same value), which is no error. Defaults to `false`: a store that cannot write it leaves the item as it was.
    fn set_delivery_problem(
        &self,
        run: &RunItem,
        problem: &harness_protocol::delivery_problem::DeliveryProblem,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, problem);
        async { Ok(false) }
    }
    fn launch_held(&self, run: &RunItem) -> impl Future<Output = Res<bool>> + Send {
        let _ = run;
        async {
            Err(crate::error::RunSessionError::Unavailable(
                "this store cannot launch a held run".into(),
            ))
        }
    }
    /// Row R43: writes the next held run of a series: its Run item, its root Goal and its `run.created`, in one write that holds only
    /// while none of the three exists. `true`: written. `false`: the run exists already (an earlier look wrote it; the id is made from
    /// the series and the time, so a repeat names the same run). A store that cannot write a run reports itself unavailable.
    fn create_series_run(
        &self,
        run: &RunItem,
        goal: &GoalItem,
        created: &Envelope,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, goal, created);
        async {
            Err(crate::error::RunSessionError::Unavailable(
                "this store cannot write a run".into(),
            ))
        }
    }
    /// Issue 1205: the ids of the runs that may wait for `named` (`--after <named>`): the runs of `named`'s owner created at or after it
    /// whose index copy is `active` and names it in `startWhen.afterRun`. The index is eventually consistent, so a caller decides on each
    /// run as [`Store::get_run`] reads it. The adapter reads a bounded number of pages ([`crate::hold::WAKE_PAGES_MAX`]); a run past the
    /// bound is started by its hold's look. Defaults to none: a store that cannot query the index leaves every waiter to its hold.
    fn waiting_for(&self, named: &RunItem) -> impl Future<Output = Res<Vec<String>>> + Send {
        let _ = named;
        async { Ok(Vec::new()) }
    }
    /// [`Store::set_run_status`] for a run that stopped delivered, (issue 1107) for a run that is blocked, and (issue 1324) for a
    /// `complete` run whose goal loop the harness ended under `unfinished-claim`: the same move and the same events, and the Run item also
    /// gets the plain reason (`code: sentence`) and the resume mode, in the same write.
    fn set_run_stop(
        &self,
        run: &RunItem,
        to: GoalStatus,
        events: &[Envelope],
        reason: &str,
        mode: harness_protocol::goal::ResumeMode,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1515: moves the run to `blocked` with `events` (the reason and the status) in one write, so a run that ended otherwise meanwhile
    /// gets no word of a blocked one. The Run item gets the phase of `run` in the same write (issue 1504:
    /// `planning` says that no engine started). With `reason` it also gets that, with the resume mode `none`, as [`Store::set_run_stop`]
    /// writes them. `false` when the run is no longer in the status it was read in: nothing is written.
    fn block_run(
        &self,
        run: &RunItem,
        events: &[Envelope],
        reason: Option<&str>,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1515: writes the last event of a run in one transaction with an update of the Run item that holds only while the item has the status and the version of `run`, and raises the version. The caller read `run`,
    /// then found no `run.completed`; so of two callers one writes, and the other one reads again. `false`: the item changed, nothing is written.
    fn put_last_event(
        &self,
        run: &RunItem,
        event: &Envelope,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Issue 1515: sets the phase `delivering` with `events` in one write, only while the run is `active` (no version change). `false` when it
    /// is not: a run that is over is not told to be at work.
    fn set_delivering(
        &self,
        run_id: &str,
        events: &[Envelope],
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Writes one event item; the same id again is the same item.
    fn put_event(&self, event: &Envelope) -> impl Future<Output = Res<()>> + Send;
    /// Records the end of a run on its search item: the outcome word when there is one, and the time. An upsert that
    /// sets only those fields (and the key fields where the item is new), and never replaces a later time with an earlier one, so it holds
    /// in any order with the start's write and the backfill. A repeat is harmless.
    /// Issue 1151: with an outcome, `provider_detail` is the provider's text of a run the model provider stopped, set in the same update,
    /// and `None` takes an earlier one off; without an outcome it is not named.
    fn touch_run_index(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
    ) -> impl Future<Output = Res<()>> + Send;
    /// Issue 1235: [`Store::touch_run_index`] for the end of a run that names its outcome word. With `code` the same update also sets
    /// `outcomeCode` (the wire word of the outcome, `stopped_other`) and `goalStop` (the goal loop's stop, the shape of `DirectGoalStop`),
    /// and a `goal_stop` of `None` takes an earlier stop off, as an outcome without the provider's text takes that text off. Without
    /// `code` it is [`Store::touch_run_index`], which names neither attribute. A store without search items stores what that one stores.
    fn touch_run_index_end(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
        code: Option<&str>,
        goal_stop: Option<&harness_protocol::direct::DirectGoalStop>,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (code, goal_stop);
        self.touch_run_index(run, outcome, last_activity, provider_detail)
    }
    /// Issue 1362: [`Store::touch_run_index_end`] that also names the model a run that switched ended on and its switch count: with `code`,
    /// `ended_on` sets `endedOnModelId` (a string) and `modelSwitches` (a number) in the same update, and `None` takes earlier ones off.
    /// Without `code` neither is named. [`Store::touch_run_index_end`] names neither attribute. A store without search items stores what
    /// that one stores.
    #[allow(clippy::too_many_arguments)]
    fn touch_run_index_ended_on(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
        code: Option<&str>,
        goal_stop: Option<&harness_protocol::direct::DirectGoalStop>,
        ended_on: Option<(&str, u32)>,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = ended_on;
        self.touch_run_index_end(
            run,
            outcome,
            last_activity,
            provider_detail,
            code,
            goal_stop,
        )
    }
    /// Records a fact of the run's start on its search item: the commit it started from (`baseSha`, issue 1161) or which machine it got and
    /// why. Only where the item holds none (`if_not_exists`), so a later session or a retry of the start keeps the
    /// first one; `runId` and `createdAt` where the item is new, and nothing else. The run list names it. A store without search items stores nothing.
    fn put_run_fact(
        &self,
        run: &RunItem,
        attribute: &str,
        value: &str,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (run, attribute, value);
        async { Ok(()) }
    }
    /// Row R43 (review): writes the start fields of the search item of a run run-session created (the next run of a series), as control-api's
    /// start writes them (`control_api::run_index::write_at_start`): `runId`, `createdAt`, the prompt head, `repository`, `lastActivity` and
    /// the model, each only where it is not set (`if_not_exists`), so a repeat, the backfill and a later writer keep what is there. The item
    /// is the one [`ham_core::run_index::RunIndexItem::at_start`] builds. A store without search items stores nothing.
    fn put_run_index_start(
        &self,
        owner: &str,
        item: &ham_core::run_index::RunIndexItem,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (owner, item);
        async { Ok(()) }
    }
    /// The name stored on the run's search item, `None` when the item holds none or does not exist. A consistent read:
    /// a retry of the naming op must see the name its first invocation wrote. A store without search items has no names.
    fn run_name(&self, run: &RunItem) -> impl Future<Output = Res<Option<String>>> + Send {
        let _ = run;
        async { Ok(None) }
    }
    /// Stores the run's name on its search item with `source` and the route `model` that wrote it, only when the item holds no
    /// name; `false` when it held one, which then stands. The update sets the three name attributes and, where the item is new,
    /// `runId` and `createdAt`, and nothing else: the time, the outcome and the prompt head belong to other writers. A store
    /// without search items stores nothing.
    fn put_run_name(
        &self,
        run: &RunItem,
        name: &str,
        source: &str,
        model: &str,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, name, source, model);
        async { Ok(false) }
    }
    /// What the tag branch needs of the run's search item before it acts: the marker that says the automatic step finished and the
    /// tags the person removed, in one consistent read of those two attributes. `None` when the item does not exist. A value of the wrong type is
    /// no value, except that the removal list keeps the entries it can read: the person's removal wins, so it must never be forgotten.
    /// A store without search items has no tag state.
    fn tag_state(&self, run: &RunItem) -> impl Future<Output = Res<Option<TagMarks>>> + Send {
        let _ = run;
        async { Ok(None) }
    }
    /// The vocabulary window: the tag lists of the owner's `limit` newest search items (at most 200), newest first, read from the
    /// partition of the stored run's owner with one eventually consistent `Query` that projects the three tag lists only. An item that
    /// cannot be decoded is skipped and counted. A store without search items has no vocabulary.
    fn tag_vocabulary(
        &self,
        run: &RunItem,
        limit: u32,
    ) -> impl Future<Output = Res<VocabRead>> + Send {
        let _ = (run, limit);
        async { Ok(VocabRead::default()) }
    }
    /// The tag lists of the run a follow-up continues (`run.continue_from`), read from the follow-up's own owner partition after the
    /// parent's Run item (for its `createdAt`). `None` when the run continues nothing, the parent run or its search item does not exist,
    /// or the parent belongs to another principal (its item is then never read).
    fn parent_tags(&self, run: &RunItem) -> impl Future<Output = Res<Option<TagState>>> + Send {
        let _ = run;
        async { Ok(None) }
    }
    /// A follow-up copies its parent's user and off lists once (`runtag::dynamo::inherit_update`): `false` when the item already holds a
    /// revision or an earlier copy, which then stand (a person's edit that came first wins), and when both lists are empty (nothing to
    /// write). A store without search items writes nothing.
    fn put_run_tags_inherit(
        &self,
        run: &RunItem,
        parent_run_id: &str,
        user: &[String],
        off: &[String],
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, parent_run_id, user, off);
        async { Ok(false) }
    }
    /// Stores the automatic tags once (`runtag::dynamo::auto_update`): the list (left out when empty), the marker, the route
    /// and prompt version when the model answered. `false` when the item holds the marker already, which then stands. A store without
    /// search items writes nothing.
    fn put_run_tags_auto(
        &self,
        run: &RunItem,
        tags: &[String],
        carried: &[String],
        at: &str,
        answered: Option<Answered<'_>>,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (run, tags, carried, at, answered);
        async { Ok(false) }
    }
    /// Issue 569: the tag lists of the run's own search item and its repository text, read from the partition of the stored run's owner
    /// (what [`ham_core::runtag::effective::effective`] needs to say which tags the run shows). `None` when the item does not exist. A store
    /// without search items has none.
    fn run_tag_lists(
        &self,
        run: &RunItem,
    ) -> impl Future<Output = Res<Option<RunTagLists>>> + Send {
        let _ = run;
        async { Ok(None) }
    }
    /// Issue 569: which of `tags` (distinct by comparison key) already have a synonym item in the partition `owner_pk`, with one
    /// `BatchGetItem` of their keys (`runtag::dynamo::synonyms_sk`) that projects the tag only; the keys DynamoDB leaves unprocessed are
    /// read once more, and a key still unprocessed after that is reported as unknown: neither held nor missing. A store without the
    /// dictionary holds every tag (nothing is asked).
    fn synonym_lookup(
        &self,
        owner_pk: &str,
        tags: &[String],
    ) -> impl Future<Output = Res<SynonymLookup>> + Send {
        let _ = owner_pk;
        let held = tags.to_vec();
        async move {
            Ok(SynonymLookup {
                held,
                unknown: Vec::new(),
            })
        }
    }
    /// Issue 569: writes one synonym item once (`runtag::dynamo::synonyms_put`, `attribute_not_exists(SK)`): `false` when an item with the
    /// key exists, which then stands. A store without the dictionary writes nothing.
    fn put_synonyms(
        &self,
        spec: &ham_core::runtag::dynamo::PutSpec,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = spec;
        async { Ok(false) }
    }
    /// Writes the run's research policy row into the research table unless the run already has one, so a retried `prepare`
    /// keeps the first. The default does nothing: a store with no research table leaves research off, because the route answers `disabled`
    /// to a run without a row.
    fn put_research_policy(
        &self,
        _item: &harness_protocol::research::PolicyItem,
    ) -> impl Future<Output = Res<()>> + Send {
        async { Ok(()) }
    }
    /// Clears a run whose execution ended early: the Run item's `status`, `version` and `aborted`, the root Goal's
    /// `status` and `version` and the events, together. `false` on a lost race (the caller re-reads).
    fn abort_run(
        &self,
        run: &RunItem,
        goal: Option<&GoalItem>,
        events: &[Envelope],
    ) -> impl Future<Output = Res<bool>> + Send;
    /// Whether the run's Agent item registered `transcript.v1`: its image writes a stored conversation. A store that has not
    /// implemented it answers no, and the run is left to the run index's own fields.
    fn transcript_supported(&self, run_id: &str) -> impl Future<Output = Res<bool>> + Send {
        let _ = run_id;
        async { Ok(false) }
    }
    /// The text of the answers the run's user gave, oldest first: the `Instruct` controls that carry text and an origin of
    /// `user`. Sources the engine cannot write.
    fn user_answers(&self, run_id: &str) -> impl Future<Output = Res<Vec<String>>> + Send {
        let _ = run_id;
        async { Ok(Vec::new()) }
    }
    /// Writes a run's search body into its chat item under the owner's partition: `pk` and `sk` name the item (`CHAT#`, never the
    /// run index's `SRCH#`, which the run list reads whole); only the body's attributes are set (an update, so a repeat of this call is
    /// safe), and never `ownerPrincipalArn`.
    fn put_search_body(&self, item: &SearchWrite<'_>) -> impl Future<Output = Res<()>> + Send {
        let _ = item;
        async {
            Err(RunSessionError::Unavailable(
                "this store holds no search items".into(),
            ))
        }
    }
}

/// What the tag branch reads of the search item before it acts: the marker and the person's removals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagMarks {
    /// The marker: the automatic step finished (the model answered, even with an empty list, or inherited tags were written).
    pub at: Option<String>,
    /// The tags the person removed from this run.
    pub off: Vec<String>,
}

/// Issue 569: the tag lists of a run's search item and the item's repository text (empty when the item has none: the run's target text
/// is then used, as the list row does).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunTagLists {
    pub auto: Vec<String>,
    pub user: Vec<String>,
    pub off: Vec<String>,
    pub repository: String,
}

/// Issue 569: what one batch read of synonym items found: the tags whose item exists, and the tags whose key DynamoDB left unprocessed
/// twice (unknown: not sent to the model). Every other asked tag is missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynonymLookup {
    pub held: Vec<String>,
    pub unknown: Vec<String>,
}

/// The vocabulary window as read: the tag lists of the items that decoded, newest first, and how many items did not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VocabRead {
    pub items: Vec<VocabItem>,
    pub skipped: usize,
}

/// What one search-body write carries.
#[derive(Clone, Debug)]
pub struct SearchWrite<'a> {
    /// `OWNER#<sha256 of the run owner's ARN>` and `CHAT#<createdAt>#<runId>` (the chat item, not the run index's).
    pub pk: &'a str,
    pub sk: &'a str,
    pub run_id: &'a str,
    pub created_at: &'a str,
    pub body: &'a ham_core::runsearch::SearchBody,
    /// When the body was built (RFC 3339).
    pub indexed_at: &'a str,
}

pub trait Tokens: Send + Sync {
    /// KMS-encrypts the task token under `ctx`; returns the base64 ciphertext.
    fn encrypt(&self, token: &str, ctx: &TokenContext) -> impl Future<Output = Res<String>> + Send;
    /// The plaintext of a ciphertext [`Tokens::encrypt`] made under the same `ctx` (the session nonce is read back
    /// by a retry of `start-session`); KMS refuses any other context.
    fn decrypt(
        &self,
        ciphertext: &str,
        ctx: &TokenContext,
    ) -> impl Future<Output = Res<String>> + Send;
}

/// The package index token of the session: minted here with the Lambda's own role,
/// outside the VM, and handed to agentd in the invocation.
pub trait PackageTokens: Send + Sync {
    /// A token lasting `duration_s`; `None` on a stage without a package index.
    fn token(&self, duration_s: u32)
    -> impl Future<Output = Result<Option<String>, String>> + Send;
}

/// The worker runtime at a qualifier (the run's pinned endpoint).
/// What a read of the stage's deploy lock found ([`Sessions::deploy_lock`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageLock {
    /// No lock: the stage is not being updated.
    Absent,
    /// The lock as SSM holds it; control-api's judgement says whether it closes the stage.
    Held(control_api::handler::DeployLock),
    /// The stage's own setup refuses the read; the words of the refusal.
    Unreadable(String),
}

pub trait Sessions: Send + Sync {
    /// The worker runtime's ARN, looked up now (the SSM parameter the runtimes stack writes). `None` for an adapter with no lookup:
    /// a test, or a deployment whose `Config.runtime_arn` is fixed. The real adapter reads on every call, so the function does not
    /// have to be able to read the parameter to start (a half-deployed stage once killed it at init, and with it every op, the
    /// Blocked state and the reaper). The Lambda reads it through [`crate::stage_reads::StageReads`] (issue 1429), which keeps an ARN
    /// for at most 30 s and drops it when its look at the deploy lock finds a deploy at work, so a warm function sees a parameter that was
    /// written after it started at most 30 s late. `Invalid` means the stage has no runtime (no retry can help this run); `Unavailable` means the read
    /// failed for a reason that can pass, after the tries of `StageReads`. Issue 1436: on a stage whose deploy wrote the function's variable
    /// `HAMH_STAGE_DEPLOYED` ([`crate::stage_values`]), the Lambda answers from that value with no call and keeps nothing.
    fn runtime_arn(&self) -> impl Future<Output = Res<Option<String>>> + Send {
        async { Ok(None) }
    }
    /// The Instances worker runtime's ARN, looked up now like [`Sessions::runtime_arn`]. `None` is an adapter with no Instances
    /// parameter named; `Invalid` is a stage whose parameter is absent or holds no ARN (this run can never start on it).
    fn instances_runtime_arn(&self) -> impl Future<Output = Res<Option<String>>> + Send {
        async { Ok(None) }
    }
    /// The id of the capacity provider the Instances runtime runs on, looked up now like [`Sessions::instances_runtime_arn`]: the stack that
    /// creates the provider publishes the id as an SSM parameter, and the function holds only the parameter's name. `None` is an adapter with no
    /// parameter named; `Invalid` is a stage whose parameter is absent or holds no provider id; `Unavailable` is a read that may pass on a retry.
    /// The stage's deploy lock, read now (the SSM parameter setup and deploy hold while they change the stage); the Lambda keeps an
    /// answer for at most 2 s ([`crate::stage_reads::StageReads`], issue 1429), so a look may answer what SSM held up to 2 s before. [`StageLock::Absent`]
    /// when it does not exist or the adapter names no parameter; [`StageLock::Unreadable`] when the stage's own setup refuses the read (a role
    /// without the grant), which leaves the stage open as control-api's admission does; `Unavailable` for a read that may pass on a retry.
    /// Issue 1436: on a stage whose deploy wrote the function's variable `HAMH_STAGE_DEPLOYED`, the Lambda reads the harness table item
    /// `STAGE#deploy-lock` in place of the parameter, with the same keep and tries; a table that does not exist is [`StageLock::Unreadable`].
    fn deploy_lock(&self) -> impl Future<Output = Res<StageLock>> + Send {
        async { Ok(StageLock::Absent) }
    }
    /// Issue 1205: starts the execution `name` of the run machine `machine_arn` with `input`, the name and input of the hold machine's
    /// `Launch`, so a start here and a start there are the same start. An execution of that name that exists already (running with the
    /// same input, or closed) is a success: the run was started. A client that cannot start reports itself unavailable.
    fn start_run(
        &self,
        machine_arn: &str,
        name: &str,
        input: &serde_json::Value,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (machine_arn, name, input);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot start the run machine".into(),
            ))
        }
    }
    /// Row R43: starts the execution `name` of the stage's hold machine `machine_arn` with `input` (`{runId, hold: {checks: 0}}`, the input
    /// control-api gives a held run), for the next run of a series. An execution of that name that exists already is a success. A client
    /// that cannot start the hold machine reports itself unavailable.
    fn start_hold(
        &self,
        machine_arn: &str,
        name: &str,
        input: &serde_json::Value,
    ) -> impl Future<Output = Res<()>> + Send {
        let _ = (machine_arn, name, input);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot start the hold machine".into(),
            ))
        }
    }
    fn capacity_provider_id(&self) -> impl Future<Output = Res<Option<String>>> + Send {
        async { Ok(None) }
    }
    /// Issue 1247: the protocol version of the image of `version` of the worker runtime (`instances`: the Instances one), the SSM parameter the deploy writes for each
    /// worker runtime version it makes. `None`: no parameter (a version made before the parameter existed) or an adapter with no lookup.
    /// The deploy writes each such parameter once, before `live` moves to the version, so the Lambda keeps a protocol it found for the life of the
    /// container ([`crate::stage_reads::StageReads`], issue 1429) and keeps no answer of `None`.
    fn image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> impl Future<Output = Res<Option<String>>> + Send {
        let _ = (instances, version);
        async { Ok(None) }
    }
    fn endpoint(
        &self,
        runtime_arn: &str,
        name: &str,
    ) -> impl Future<Output = Res<Option<EndpointState>>> + Send;
    fn invoke(
        &self,
        runtime_arn: &str,
        qualifier: &str,
        session_id: &str,
        body: &[u8],
    ) -> impl Future<Output = Res<Vec<u8>>> + Send;
    /// `StopRuntimeSession`; `false` when the session had already ended (AgentCore's not-found). Any other failure is an
    /// error: a session that could not be stopped is still running.
    fn stop(
        &self,
        runtime_arn: &str,
        qualifier: &str,
        session_id: &str,
    ) -> impl Future<Output = Res<bool>> + Send;
    /// `DeleteCapacityProviderSession`: ends an Instances session, its machine and its billing; `false` when the session had already
    /// ended. Any other failure is an error: a machine that could not be deleted is still billing. `StopRuntimeSession` alone does not end it.
    fn delete_provider_session(
        &self,
        capacity_provider_id: &str,
        session_id: &str,
    ) -> impl Future<Output = Res<bool>> + Send {
        let _ = (capacity_provider_id, session_id);
        async { Ok(false) }
    }
}

/// One object of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub key: String,
    pub size: u64,
}

/// A page of a listing, in key order, and whether more keys follow the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectPage {
    pub objects: Vec<ObjectInfo>,
    pub truncated: bool,
}

/// What a HEAD of one version of an object told: the SHA-256 checksum S3 stored with it, as S3 reports it (base64), when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectFacts {
    pub sha256_base64: Option<String>,
    /// Issue 864: the version id S3 answered for the object (`x-amz-version-id`), when it answered one.
    pub version_id: Option<String>,
}

/// Objects of the harness bucket, by key.
pub trait Blobs: Send + Sync {
    fn get(&self, key: &str) -> impl Future<Output = Res<Option<Vec<u8>>>> + Send;
    fn exists(&self, key: &str) -> impl Future<Output = Res<bool>> + Send;
    /// The first `max_bytes` bytes of the object;
    /// `None`: no such key. A client without a ranged read reads the object whole and cuts it.
    fn get_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> impl Future<Output = Res<Option<Vec<u8>>>> + Send {
        async move {
            Ok(self.get(key).await?.map(|mut bytes| {
                bytes.truncate(usize::try_from(max_bytes).unwrap_or(usize::MAX));
                bytes
            }))
        }
    }
    /// Writes the object unless the key exists; `false` when it existed.
    fn put_if_absent(&self, key: &str, body: &[u8]) -> impl Future<Output = Res<bool>> + Send;
    /// Writes the object, replacing what the key held. The bucket keeps
    /// versions, so the earlier object stays as an earlier version. A client that cannot write reports itself unavailable.
    fn put(&self, key: &str, body: &[u8]) -> impl Future<Output = Res<()>> + Send {
        let _ = (key, body);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot replace an object".into(),
            ))
        }
    }
    /// At most `max_keys` (1 to 1,000) objects under `prefix` whose keys sort after `start_after`, in key order. A client that
    /// cannot list reports itself unavailable.
    fn list(
        &self,
        prefix: &str,
        start_after: Option<&str>,
        max_keys: usize,
    ) -> impl Future<Output = Res<ObjectPage>> + Send {
        let _ = (prefix, start_after, max_keys);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot list".into(),
            ))
        }
    }
    /// Deletes the object at `key` (issue 1157); a key that is not there is a success. The bucket keeps versions, so this leaves a delete
    /// marker and the bucket's rule removes the earlier version. A client that cannot delete reports itself unavailable.
    fn delete(&self, key: &str) -> impl Future<Output = Res<()>> + Send {
        let _ = key;
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot delete".into(),
            ))
        }
    }
    /// One object's bytes, refused above `max_bytes` (an object the engine may have written is never read unbounded: the function
    /// has 256 MB). `None`: no such key, or larger than `max_bytes`.
    fn get_bounded(
        &self,
        key: &str,
        max_bytes: usize,
    ) -> impl Future<Output = Res<Option<Vec<u8>>>> + Send {
        let _ = (key, max_bytes);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot read objects".into(),
            ))
        }
    }
    /// One object's bytes at `version_id`, or at the current version when `None`, refused above `max_bytes`. `None`: no such key, no
    /// such version, or larger than `max_bytes`. A client that cannot read a version reports itself unavailable, never the current object.
    fn get_version_bounded(
        &self,
        key: &str,
        version_id: Option<&str>,
        max_bytes: usize,
    ) -> impl Future<Output = Res<Option<Vec<u8>>>> + Send {
        let _ = (key, version_id, max_bytes);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot read a version of an object".into(),
            ))
        }
    }
    /// A HEAD of `version_id`, or of the current version when `None`, with the stored checksum. `None`: no such key or version.
    fn head_version(
        &self,
        key: &str,
        version_id: Option<&str>,
    ) -> impl Future<Output = Res<Option<ObjectFacts>>> + Send {
        let _ = (key, version_id);
        async {
            Err(RunSessionError::Unavailable(
                "this client cannot read a version of an object".into(),
            ))
        }
    }
}
