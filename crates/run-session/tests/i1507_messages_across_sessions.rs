//! Issue 1507: messages reach a run in every session, until the run itself ends. The worker's real message module (its HTTP store over the
//! four internal routes), the real message ledger and the real ops of run-session work on one table here: a session starts from the
//! invocation run-session sent, ends the way agentd ends it, and the next one starts through `next-slice` and `start-session`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use agentd::BoxFuture;
use agentd::acp::Watched;
use agentd::direct::classify::{Classified, PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, Event, FirstPromptAsk, HookEnv, PromptSent, SessionEnd, SessionEnded,
    SessionStarted, Shutdown, TurnEnd, TurnVote, first_prompt_with,
};
use agentd::direct::messages::http::{HttpMessageStore, Transport, new_generation, notice_of};
use agentd::direct::messages::{MessagesHook, Settings, Wiring};
use agentd::events::{EventRecorder, TurnControls};
use agentd::logging::MemoryLog;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{DirectInvocationRequest, DirectOutcome, s3};
use harness_protocol::envelope::EventType;
use harness_protocol::messages::{
    Admission, ClaimRequest, MessageMode, MessageState, OutcomeRequest, RejectReason, SealRequest,
    SendMessageRequest, SessionReport,
};
use harness_protocol::target::RunTarget;
use message_ledger::mem::MemTable;
use message_ledger::{Ledger, LedgerError, Refusal};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::fakes::*;

const SLICE_S: u32 = 600;

pub(crate) fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn message(n: u32, text: &str, mode: MessageMode) -> SendMessageRequest {
    SendMessageRequest {
        message_id: mid(n),
        text: text.into(),
        mode,
        confirms: None,
        model: None,
        fetch_branch: None,
        check: None,
    }
}

/// worker-api's four message routes over the real ledger: the body is parsed as the route parses it and a refusal keeps its status and
/// code.
struct Routes(MemTable);

fn answer<T: serde::Serialize>(r: Result<T, LedgerError>) -> (u16, Vec<u8>) {
    let (status, body) = match r {
        Ok(v) => (200, serde_json::to_value(&v).unwrap()),
        Err(LedgerError::Refused(r)) => (
            r.status(),
            json!({"code": r.code(), "message": r.message()}),
        ),
        Err(LedgerError::Unavailable(m)) => {
            (503, json!({"code": "store_unavailable", "message": m}))
        }
    };
    (status, serde_json::to_vec(&body).unwrap())
}

impl Transport for Routes {
    fn post<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            let l = Ledger::new(self.0.clone());
            Ok(match path {
                "/internal/message-session" => {
                    let r: SessionReport = serde_json::from_slice(&body).unwrap();
                    answer(
                        l.report_session(&r.run_id, &r.generation, &r.epoch, r.number)
                            .await,
                    )
                }
                "/internal/message-claim" => {
                    let r: ClaimRequest = serde_json::from_slice(&body).unwrap();
                    let (id, limit) = (r.message_id.as_deref(), r.limit.unwrap_or(1));
                    answer(
                        l.claim(&r.run_id, &r.generation, &r.epoch, id, limit, false)
                            .await,
                    )
                }
                "/internal/message-seal" => {
                    let r: SealRequest = serde_json::from_slice(&body).unwrap();
                    answer(l.seal(&r.run_id, &r.generation, &r.epoch, r.mode).await)
                }
                "/internal/message-outcome" => {
                    let r: OutcomeRequest = serde_json::from_slice(&body).unwrap();
                    let (id, at) = (&r.message_id, r.attempt);
                    answer(
                        l.outcome(&r.run_id, &r.generation, &r.epoch, id, at, &r.outcome)
                            .await,
                    )
                }
                other => panic!("no such route: {other}"),
            })
        })
    }
}

/// The worker of one session: the real message module, wired from the invocation run-session sent.
pub(crate) struct Worker {
    pub(crate) hook: Arc<MessagesHook>,
    env: HookEnv,
    pub(crate) epoch: String,
    log: Arc<MemoryLog>,
}

pub(crate) fn raw(watched: Watched<Result<PromptDone, agentd::acp::AcpError>>) -> RawEnd {
    RawEnd {
        watched,
        cancel_sent: false,
        message: "Worked on pct(a, b).".into(),
        setup_error: None,
    }
}

pub(crate) fn timed_out() -> Classified {
    classify(&raw(Watched::TimedOut))
}

pub(crate) fn done_raw() -> RawEnd {
    raw(Watched::Done(Ok(PromptDone {
        stop_reason: "end_turn".into(),
        usage: None,
    })))
}

impl Worker {
    /// The worker the newest invocation starts, with its engine's session reported.
    pub(crate) async fn start(mem: &Mem) -> Worker {
        let routes = Arc::new(Routes(mem.0.msgs.clone()));
        Self::start_over(mem, routes, Settings::for_tests()).await
    }

    /// [`Worker::start`] with the internal API behind `routes`.
    async fn start_over(mem: &Mem, routes: Arc<dyn Transport>, settings: Settings) -> Worker {
        let body = mem.invocations().pop().expect("a session was invoked");
        let req: DirectInvocationRequest = serde_json::from_value(body).unwrap();
        let log = MemoryLog::new();
        let app =
            agentd::server::App::new(agentd::config::Config::from_vars(|_| None), log.clone());
        let rec = EventRecorder::new(RUN, "direct");
        let (controls, _) = TurnControls::new();
        let env = HookEnv::new(&app, &req, &rec, &controls);
        let store = HttpMessageStore::new(routes, RUN, "direct", &new_generation());
        let hook = MessagesHook::new(Arc::new(store), settings);
        hook.bind(Wiring::new(env.ctl.clone(), controls.subscribe(), log.clone()).with_events(rec));
        let epoch = format!("engine-session-{}", req.turn);
        hook.on_event(&Event::SessionStarted(SessionStarted {
            session_id: &epoch,
            number: 1,
            response: &json!({}),
            cwd: "/w",
            trigger: None,
        }));
        hook.flush().await;
        Worker {
            hook,
            env,
            epoch,
            log,
        }
    }

    /// The events answer: the notices of the pending messages.
    pub(crate) async fn hand_out(&self, mem: &Mem) {
        let notices = mem.ledger().notices(RUN).await.unwrap();
        self.hook.offer(
            notices
                .into_iter()
                .filter_map(|n| notice_of(&PendingControl::Message(n)))
                .collect(),
        );
    }

    /// The engine ended its turn: the module's vote.
    async fn turn_end(&self) -> TurnVote {
        let raw = done_raw();
        let classified = classify(&raw);
        self.hook
            .on_turn_end(&TurnEnd {
                n: 1,
                session_id: Some(&self.epoch),
                session: 1,
                raw: &raw,
                classified: &classified,
                files_changed: Some(1),
                interrupted: false,
                engine_working: false,
                time_left: Duration::from_secs(10_000),
                tool_calls: 1,
            })
            .await
    }

    /// The prompt with `text` went out as prompt `no`.
    pub(crate) async fn sent(&self, no: u32, text: &str) {
        self.hook.on_event(&Event::PromptSent(PromptSent {
            no,
            session_id: &self.epoch,
            text,
            origin: None,
        }));
        self.hook.flush().await;
    }

    /// The end sequence: the module is told how the session ended.
    pub(crate) async fn end(&self, classified: &Classified) {
        let end = Shutdown {
            env: &self.env,
            classified,
        };
        self.hook.on_shutdown(&end).await;
    }
}

pub(crate) fn seeded(max_run_s: u32) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": max_run_s}),
    );
    mem
}

pub(crate) async fn op(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

pub(crate) async fn start_session(mem: &Mem, slice: u32) {
    op(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": format!("t{slice}"), "staged": staged(), "slice": slice}),
    )
    .await;
}

/// What the session limit leaves: the work of session `n` at a head of its own, its summary and its turn-complete with `handoff`.
pub(crate) fn handed_over(mem: &Mem, n: u32) -> Value {
    let head = format!("{n:x}").repeat(40);
    mem.set_now_ms(mem.now_ms() + u64::from(SLICE_S) * 1000);
    mem.put_bundle_t(n);
    let mut s =
        serde_json::to_value(summary(DirectOutcome::StoppedTimeout, Some("m"), true)).unwrap();
    s["turn"] = json!(n);
    s["git"]["headSha"] = json!(head);
    s["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)));
    mem.put_summary_t(n, &serde_json::from_value(s).unwrap());
    json!({"turn": {
        "summary": "Worked on pct(a, b).", "runId": RUN, "agentId": "direct", "turn": n,
        "finishReason": "stopped_timeout", "outcome": "completed", "handoff": true,
        "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": head,
    }, "failure": {}})
}

pub(crate) fn lost() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": ""}})
}

pub(crate) async fn next_slice(mem: &Mem, n: u32, session: Value) -> Value {
    op(
        mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session,
            "loop": {"slice": n, "lost": 0, "empty": 0, "continue": true, "endReason": null}}),
    )
    .await
}

pub(crate) async fn send(
    mem: &Mem,
    n: u32,
    text: &str,
    mode: MessageMode,
) -> Result<(), LedgerError> {
    let sent = mem
        .ledger()
        .admit(RUN, OWNER, &message(n, text, mode))
        .await;
    sent.map(|_| ())
}

async fn state(mem: &Mem, n: u32) -> (MessageState, Option<RejectReason>) {
    let m = mem
        .ledger()
        .get_message(RUN, &mid(n))
        .await
        .unwrap()
        .unwrap();
    (m.state, m.reason)
}

/// The reproduction: session 1 ends on its time limit, session 2 works, and the user sends a message.
#[tokio::test]
async fn i1507_a_message_is_accepted_between_two_sessions_and_in_the_session_after_the_time_limit()
{
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.end(&timed_out()).await;
    let session = handed_over(&mem, 1);
    let between = send(&mem, 1, "between the two sessions", MessageMode::Next).await;
    let end = next_slice(&mem, 1, session).await;
    assert_eq!(end["continue"], json!(true), "the run goes on: {end}");
    start_session(&mem, 2).await;
    let _two = Worker::start(&mem).await;
    let during = send(&mem, 2, "in session 2", MessageMode::Next).await;
    assert_eq!(
        (between, during),
        (Ok(()), Ok(())),
        "between the sessions, and while session 2 works"
    );
}

/// Point 2: what waited at the end of session 1 and what came between the sessions goes out in session 2, once and in the order sent.
#[tokio::test]
async fn i1507_messages_that_waited_are_delivered_in_the_next_session_once_and_in_order() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "first", MessageMode::Next).await.unwrap();
    one.hand_out(&mem).await;
    one.end(&timed_out()).await;
    assert_eq!(
        state(&mem, 1).await,
        (MessageState::Pending, None),
        "the message waits for the next session"
    );
    let session = handed_over(&mem, 1);
    send(&mem, 2, "second", MessageMode::Next).await.unwrap();
    next_slice(&mem, 1, session).await;
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    let mut got = Vec::new();
    for no in 2..6 {
        two.hand_out(&mem).await;
        let TurnVote::Prompt(text) = two.turn_end().await else {
            break;
        };
        two.sent(no, &text).await;
        got.push(text);
    }
    assert_eq!(got, ["first", "second"]);
    for n in [1, 2] {
        assert_eq!(state(&mem, n).await, (MessageState::Delivered, None), "{n}");
    }
}

/// Point 2 after a lost session, whose worker closed nothing: the message that waited goes to the next session with no confirmation; the
/// one the lost worker had claimed is never sent again.
#[tokio::test]
async fn i1507_after_a_lost_session_the_waiting_message_goes_on_and_the_claimed_one_is_unknown() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "claimed", MessageMode::Next).await.unwrap();
    one.hand_out(&mem).await;
    assert!(matches!(one.turn_end().await, TurnVote::Prompt(_)));
    send(&mem, 2, "waiting", MessageMode::Next).await.unwrap();
    assert_eq!(state(&mem, 1).await.0, MessageState::Dispatching);
    mem.set_now_ms(T0 + 1_300_000);
    mem.put_snapshot_t(1, HEAD);
    let end = next_slice(&mem, 1, lost()).await;
    assert_eq!(end["continue"], json!(true), "{end}");
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    two.hand_out(&mem).await;
    assert_eq!(two.turn_end().await, TurnVote::Prompt("waiting".into()));
    assert_eq!(state(&mem, 1).await.0, MessageState::DeliveryUnknown);
}

/// Point 3 (what stays): a session that ends the run seals it, and the refusal keeps its words.
#[tokio::test]
async fn i1507_a_run_that_ends_in_its_session_refuses_messages_as_before() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "too late", MessageMode::Next).await.unwrap();
    one.end(&classify(&done_raw())).await;
    let sealed = (MessageState::Rejected, Some(RejectReason::RunSealed));
    assert_eq!(state(&mem, 1).await, sealed);
    let refused = send(&mem, 2, "after the end", MessageMode::Next).await;
    let words = Refusal::RunSealed(Some(RejectReason::RunSealed));
    assert_eq!(refused, Err(words.into()));
    let page = mem.ledger().list(RUN).await.unwrap();
    assert_eq!(page.admission, Admission::Closed);
}

fn sealed() -> (MessageState, Option<RejectReason>) {
    (MessageState::Rejected, Some(RejectReason::RunSealed))
}

async fn admission(mem: &Mem) -> Admission {
    mem.ledger().list(RUN).await.unwrap().admission
}

/// A staged answer that names no base commit (an empty repository): the run cannot start a second session.
fn staged_without_base() -> Value {
    let mut v = staged();
    v.as_object_mut().unwrap().remove("baseSha");
    v
}

/// Point 3: the session handed over and no session can follow (a failed hand-over). The service, which decided it, closes the run at once,
/// before the delivery, so no message is accepted that no session will take; also when the decision is asked again.
#[tokio::test]
async fn i1507_a_hand_over_that_no_session_follows_closes_the_run_with_the_decision() {
    let mem = seeded(4_500);
    let start = json!({"op": "start-session", "runId": RUN, "taskToken": "t1", "staged": staged_without_base(), "slice": 1});
    op(&mem, start).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    one.end(&timed_out()).await;
    let session = handed_over(&mem, 1);
    let ask = json!({"op": "next-slice", "runId": RUN, "staged": staged_without_base(), "session": session,
        "loop": {"slice": 1, "lost": 0, "empty": 0, "continue": true, "endReason": null}});
    // The close fails once after the decision is stored: the retry closes.
    mem.fail(
        "close_messages",
        run_session::error::RunSessionError::Unavailable("throttled".into()),
    );
    let first = handle(&mem.deps(), &serde_json::from_value(ask.clone()).unwrap()).await;
    assert!(first.is_err(), "{first:?}");
    let end = op(&mem, ask).await;
    assert_eq!(end["continue"], json!(false), "{end}");
    assert_eq!(state(&mem, 1).await, sealed());
    assert!(send(&mem, 2, "too late", MessageMode::Next).await.is_err());
}

/// Point 3: a lost session with no time left for another one.
#[tokio::test]
async fn i1507_a_lost_session_with_no_time_left_closes_the_run_with_the_decision() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let _one = Worker::start(&mem).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    mem.put_snapshot_t(1, HEAD);
    mem.set_now_ms(T0 + 4_400_000);
    let end = next_slice(&mem, 1, lost()).await;
    assert_eq!(end["continue"], json!(false), "{end}");
    assert_eq!(state(&mem, 1).await, sealed());
    assert_eq!(admission(&mem).await, Admission::Closed);
}

pub(crate) async fn plan(mem: &Mem, slice: u32, session: Value) -> Value {
    op(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session,
            "loop": {"slice": slice, "lost": 0, "empty": 0, "continue": false, "endReason": null}}),
    )
    .await
}

/// `next-slice` itself failed and the machine went on to the delivery: a session that handed over sealed nothing, so the delivery closes
/// the run, and the run's card names the message that waited.
#[tokio::test]
async fn i1507_the_delivery_closes_a_run_whose_hand_over_was_never_decided_and_names_the_message() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    one.end(&timed_out()).await;
    let p = plan(&mem, 1, handed_over(&mem, 1)).await;
    assert_eq!(state(&mem, 1).await, sealed());
    let told: Vec<&Value> = p["observations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| o["messageId"] == json!(mid(1)))
        .collect();
    assert_eq!(told.len(), 1, "{p}");
    assert_eq!(told[0]["kind"], json!("message_not_delivered"));
    assert_eq!(told[0]["messageReason"], json!("run-sealed"));
}

/// Point 5: a worker of a release before the change sealed the run at its hand-over. The start of the next session opens the run again.
/// What the older worker's seal rejected stays rejected, and the run's end names it.
#[tokio::test]
async fn i1507_the_start_of_the_next_session_opens_the_seal_of_an_older_worker() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "rejected", MessageMode::Next).await.unwrap();
    // The older worker's close: the terminal seal whatever follows.
    one.hook.close().await;
    assert_eq!(state(&mem, 1).await, sealed());
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    let sent = send(&mem, 2, "in session 2", MessageMode::Next).await;
    assert_eq!(sent, Ok(()));
    two.hand_out(&mem).await;
    assert_eq!(
        two.turn_end().await,
        TurnVote::Prompt("in session 2".into())
    );
    assert_eq!(state(&mem, 1).await, sealed(), "never delivered late");
}

/// Point 5, the reverse (what stays): beside a service of a release before the change nothing frees what waits. The next worker's report
/// holds it for the user to confirm, as at every change of session before; it is not lost.
#[tokio::test]
async fn i1507_beside_an_older_service_a_waiting_message_is_held_for_the_user() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let _one = Worker::start(&mem).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    let _two = Worker::start(&mem).await;
    let generation = new_generation();
    let ledger = mem.ledger();
    let report = ledger.report_session(RUN, &generation, "engine-session-2", 1);
    report.await.unwrap();
    assert_eq!(state(&mem, 1).await, (MessageState::Held, None));
    assert_eq!(admission(&mem).await, Admission::Open);
}

/// The plan of session 2 as `next-slice` or `plan-repair` writes it.
fn plan_two(mem: &Mem, report_only: bool, findings: Value) {
    let plan = json!({"slice": 2, "engineS": 600, "last": true,
        "restore": {"kind": "bundle", "key": s3::bundle_key_t(RUN, 1), "head": HEAD}, "baseSha": BASE, "sessionsBefore": 1,
        "secretFindings": findings, "reportOnly": report_only, "plannedAtMs": T0});
    let typed: run_session::slices::SlicePlan = serde_json::from_value(plan).unwrap();
    mem.put_blob(
        &s3::slice_record_key(RUN, 2),
        serde_json::to_vec(&typed).unwrap(),
    );
}

/// Point 4: the engine reported done, the delivery check refused the work for a secret, and a repair session starts. It is an engine
/// session like any other, so it takes messages.
#[tokio::test]
async fn i1507_a_repair_session_takes_messages() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.end(&classify(&done_raw())).await;
    assert_eq!(admission(&mem).await, Admission::Closed);
    let finding = json!([{"ruleId": "generic-api-key", "path": "a.md", "line": 3, "commit": HEAD}]);
    plan_two(&mem, false, finding);
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    assert_eq!(
        send(&mem, 1, "keep the file", MessageMode::Next).await,
        Ok(())
    );
    two.hand_out(&mem).await;
    assert_eq!(
        two.turn_end().await,
        TurnVote::Prompt("keep the file".into())
    );
}

/// Point 4: the report session starts no engine, so nothing could deliver a message: its start closes what is open.
#[tokio::test]
async fn i1507_the_start_of_a_report_session_keeps_the_run_closed() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let _one = Worker::start(&mem).await;
    // The seal of the session before never reached the service.
    send(&mem, 1, "no engine follows", MessageMode::Next)
        .await
        .unwrap();
    plan_two(&mem, true, json!([]));
    start_session(&mem, 2).await;
    assert_eq!(state(&mem, 1).await, sealed());
    assert!(send(&mem, 2, "m", MessageMode::Next).await.is_err());
}

/// Point 3: a cancelled run is not opened by a start that was on its way.
#[tokio::test]
async fn i1507_a_start_after_the_users_cancel_opens_nothing() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.hook.close().await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    let cancelled = Some("2026-12-23T10:00:00Z".to_string());
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .cancel_requested_at = cancelled;
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged(), "slice": 2}),
    )
    .unwrap();
    assert!(handle(&mem.deps(), &op).await.is_err());
    assert_eq!(admission(&mem).await, Admission::Closed);
}

/// A start that is tried again after its session took a message leaves that session's claim alone.
#[tokio::test]
async fn i1507_a_start_that_is_tried_again_never_takes_a_claim_from_the_live_session() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    send(&mem, 1, "once", MessageMode::Next).await.unwrap();
    two.hand_out(&mem).await;
    assert_eq!(two.turn_end().await, TurnVote::Prompt("once".into()));
    // The acknowledgement of the invoke was lost: the item is at session 2 and the Turn item says nothing of an invoke.
    let key = ("direct".to_string(), 2);
    mem.0
        .turns
        .lock()
        .unwrap()
        .get_mut(&key)
        .unwrap()
        .invoked_at = None;
    start_session(&mem, 2).await;
    assert_eq!(state(&mem, 1).await.0, MessageState::Dispatching);
    two.sent(2, "once").await;
    assert_eq!(state(&mem, 1).await.0, MessageState::Delivered);
}

/// A waiting message may ask for a model: the switch was handed to the worker before, so it is handed out again for the next one.
#[tokio::test]
async fn i1507_the_model_switch_of_a_waiting_message_is_handed_out_again() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "on another model", MessageMode::Next)
        .await
        .unwrap();
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    start_session(&mem, 2).await;
    assert_eq!(*mem.0.rearmed.lock().unwrap(), [mid(1)]);
}

/// A session that could not restore the work seals nothing (its engine never started); when `next-slice` failed after it, the delivery
/// closes the run.
#[tokio::test]
async fn i1507_the_delivery_closes_a_run_whose_last_session_could_not_start() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    start_session(&mem, 2).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    let turn = json!({"turn": {"summary": "", "runId": RUN, "agentId": "direct", "turn": 2,
        "finishReason": "stopped_setup_failed", "outcome": "failed"}, "failure": {}});
    plan(&mem, 2, turn).await;
    assert_eq!(state(&mem, 1).await, sealed());
}

/// The worker of the session before reports itself after the start looked: the start is tried again, which retires that worker, so the
/// message that waits is not left to it.
#[tokio::test]
async fn i1507_a_late_report_of_the_session_before_makes_the_start_try_again() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    send(&mem, 1, "waits", MessageMode::Next).await.unwrap();
    let late = new_generation();
    let ledger = mem.ledger();
    let report = ledger.report_session(RUN, &late, "engine-session-1", 1);
    report.await.unwrap();
    let deps = mem.deps();
    let e = run_session::messages::before_session(&deps, RUN, 2, false, None).await;
    assert_eq!(e.unwrap_err().error_type(), "RunSessionConflict");
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    two.hand_out(&mem).await;
    assert_eq!(two.turn_end().await, TurnVote::Prompt("waits".into()));
}

/// A run of one session: a message came while the session stored its work (it looked like a hand-over and ended the run after all), so the
/// worker's summary does not name it. The run's end does.
#[tokio::test]
async fn i1507_the_end_of_a_run_of_one_session_names_a_message_its_summary_does_not_name() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "during the upload", MessageMode::Next)
        .await
        .unwrap();
    one.end(&classify(&done_raw())).await;
    let mut session = handed_over(&mem, 1);
    session["turn"].as_object_mut().unwrap().remove("handoff");
    let p = plan(&mem, 1, session).await;
    let named = p["observations"].to_string();
    assert!(named.contains(&mid(1)), "{p}");
}

// ---- a message around a hand-over reaches the next session at once -----------------------------------------------------------------

impl Worker {
    /// The driver asks what the session's first prompt carries: the whole prompt as it goes out, or `None` for the harness's own alone.
    pub(crate) async fn first_prompt(&self) -> Option<String> {
        let ask = FirstPromptAsk {
            prompt: HAND_OVER_PROMPT,
            time_left: Duration::from_secs(10_000),
        };
        let words = self.hook.on_first_prompt(&ask).await?;
        Some(first_prompt_with(HAND_OVER_PROMPT, &words))
    }

    /// The driver's word that its engine session is over: no prompt goes out after it.
    pub(crate) fn driver_ended(&self) {
        self.hook.on_event(&Event::SessionEnded(SessionEnded {
            session_id: &self.epoch,
            number: 1,
            why: SessionEnd::RunEnded,
        }));
    }
}

const HAND_OVER_PROMPT: &str = "The harness's words, the task and the facts of the work tree.";

/// Session 1 hands over and session 2 starts; `sends[k]` is sent before the end of session 1, in the gap, and during the setup of session 2.
async fn over_a_hand_over(mem: &Mem, sends: [Vec<(u32, &str, MessageMode)>; 3]) -> Worker {
    start_session(mem, 1).await;
    let one = Worker::start(mem).await;
    let [before, gap, setup] = sends;
    for (n, text, mode) in before {
        send(mem, n, text, mode).await.unwrap();
    }
    one.driver_ended();
    one.end(&timed_out()).await;
    let session = handed_over(mem, 1);
    for (n, text, mode) in gap {
        send(mem, n, text, mode).await.unwrap();
    }
    next_slice(mem, 1, session).await;
    start_session(mem, 2).await;
    for (n, text, mode) in setup {
        send(mem, n, text, mode).await.unwrap();
    }
    Worker::start(mem).await
}

/// A message of either mode, sent before the end of session 1, in the gap or during the setup of session 2, goes out in the first prompt of
/// session 2, whether or not its hand-out came first, and never a second time.
#[tokio::test]
async fn i1507_the_first_prompt_of_the_next_session_carries_a_message_whenever_it_was_sent() {
    let mut missed = Vec::new();
    for mode in [MessageMode::Now, MessageMode::Next] {
        for (at, when) in ["before the end", "in the gap", "during the setup"]
            .iter()
            .enumerate()
        {
            for handed_out in [false, true] {
                let mem = seeded(4_500);
                let mut sends = [vec![], vec![], vec![]];
                sends[at] = vec![(1, "wrong branch, stop", mode)];
                let two = over_a_hand_over(&mem, sends).await;
                if handed_out {
                    two.hand_out(&mem).await;
                }
                let case = format!("{mode:?} {when} handed out {handed_out}");
                let Some(prompt) = two.first_prompt().await else {
                    missed.push(case);
                    continue;
                };
                assert!(prompt.starts_with(HAND_OVER_PROMPT), "{case}: {prompt}");
                assert_eq!(prompt.matches("wrong branch, stop").count(), 1, "{case}");
                two.sent(1, &prompt).await;
                assert_eq!(state(&mem, 1).await.0, MessageState::Delivered, "{case}");
                two.hand_out(&mem).await;
                assert_eq!(two.turn_end().await, TurnVote::Done, "{case}");
            }
        }
    }
    assert!(missed.is_empty(), "not in the first prompt: {missed:?}");
}

/// Every waiting message goes out in that one prompt, in the order sent whatever its mode, and each is delivered.
#[tokio::test]
async fn i1507_the_first_prompt_of_the_next_session_carries_all_that_waits_in_the_order_sent() {
    let (next, now) = (MessageMode::Next, MessageMode::Now);
    for handed_out in [false, true] {
        let mem = seeded(4_500);
        let sends = [
            vec![(1, "first words", next)],
            vec![(2, "second words", now)],
            vec![(3, "third words", next)],
        ];
        let two = over_a_hand_over(&mem, sends).await;
        if handed_out {
            two.hand_out(&mem).await;
        }
        let prompt = two.first_prompt().await.expect("the prompt carries them");
        let at: Vec<Option<usize>> = ["first words", "second words", "third words"]
            .iter()
            .map(|t| prompt.find(t))
            .collect();
        assert!(at.iter().all(Option::is_some), "{prompt}");
        assert!(at.is_sorted(), "{at:?}");
        two.sent(1, &prompt).await;
        for n in 1..=3 {
            assert_eq!(state(&mem, n).await.0, MessageState::Delivered, "{n}");
        }
    }
}

/// The first prompt cannot carry a second long message: one sent as `now` waits to interrupt that prompt once it is open; one sent as
/// `next` goes out at the end of the first turn.
#[tokio::test]
async fn i1507_what_the_first_prompt_cannot_carry_interrupts_it_or_goes_out_after_it() {
    let long = |c: &str| c.repeat(200 * 1024);
    for mode in [MessageMode::Now, MessageMode::Next] {
        let mem = seeded(4_500);
        let (a, b) = (long("a"), long("b"));
        let sends = [
            vec![],
            vec![(1, a.as_str(), MessageMode::Next), (2, b.as_str(), mode)],
            vec![],
        ];
        let two = over_a_hand_over(&mem, sends).await;
        let prompt = two.first_prompt().await.expect("the prompt carries one");
        assert!(prompt.contains(&a) && !prompt.contains(&b));
        two.hook.pretend_prompt_open(true);
        two.sent(1, &prompt).await;
        two.hook.on_event(&Event::PromptWritten { no: 1 });
        let looked = format!("message {} waited as prompt 1 opened", mid(2));
        for _ in 0..100 {
            if two.log.lines().iter().any(|l| l.contains(&looked)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let interrupts = two.log.lines().iter().any(|l| l.contains(&looked));
        assert_eq!(
            interrupts,
            mode == MessageMode::Now,
            "{:?}",
            two.log.lines()
        );
        two.hook.pretend_prompt_open(false);
        assert_eq!(two.turn_end().await, TurnVote::Prompt(b), "{mode:?}");
    }
}

/// The limit hits while the worker holds a message it never wrote to the engine: it goes back and the next session's first prompt carries it.
#[tokio::test]
async fn i1507_a_message_claimed_and_never_written_is_delivered_by_the_next_session() {
    for mode in [MessageMode::Next, MessageMode::Now] {
        let mem = seeded(4_500);
        start_session(&mem, 1).await;
        let one = Worker::start(&mem).await;
        send(&mem, 1, "claimed", mode).await.unwrap();
        one.hand_out(&mem).await;
        assert_eq!(one.turn_end().await, TurnVote::Prompt("claimed".into()));
        one.driver_ended();
        one.end(&timed_out()).await;
        assert_eq!(state(&mem, 1).await, (MessageState::Pending, None));
        next_slice(&mem, 1, handed_over(&mem, 1)).await;
        start_session(&mem, 2).await;
        let two = Worker::start(&mem).await;
        let prompt = two.first_prompt().await.expect("the prompt carries it");
        two.sent(1, &prompt).await;
        assert_eq!(state(&mem, 1).await.0, MessageState::Delivered);
    }
}

/// What stays: a message whose prompt went out is delivered when the limit hits, and the next session does not get it again.
#[tokio::test]
async fn i1507_a_message_that_was_written_when_the_limit_hits_is_not_sent_again() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "written", MessageMode::Next).await.unwrap();
    one.hand_out(&mem).await;
    assert!(matches!(one.turn_end().await, TurnVote::Prompt(_)));
    one.sent(2, "written").await;
    one.driver_ended();
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    start_session(&mem, 2).await;
    let two = Worker::start(&mem).await;
    assert_eq!(two.first_prompt().await, None);
    assert_eq!(state(&mem, 1).await.0, MessageState::Delivered);
}

// ---- the end of a run names what waited -------------------------------------------------------------------------------------------

async fn six_wait(mem: &Mem) {
    start_session(mem, 1).await;
    let one = Worker::start(mem).await;
    for n in 1..=6 {
        send(mem, n, "waits", MessageMode::Next).await.unwrap();
    }
    one.end(&timed_out()).await;
}

/// Four messages are named, and the last one says how many more there are and which command lists them.
fn four_and_two_more(observations: &Value) {
    let named = observations.as_array().expect("observations");
    assert_eq!(named.len(), 4, "{observations}");
    let more = format!("and 2 more; `ham say {RUN} --status` lists them");
    let text = named[3]["text"].as_str().unwrap();
    assert!(text.ends_with(&more), "{text}");
    assert!(!named[2]["text"].as_str().unwrap().contains("more;"));
    let last: harness_protocol::direct::DirectObservation =
        serde_json::from_value(named[3].clone()).unwrap();
    assert!(last.is_valid());
}

#[tokio::test]
async fn i1507_the_end_of_a_run_says_how_many_more_messages_were_not_delivered() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let p = plan(&mem, 1, handed_over(&mem, 1)).await;
    four_and_two_more(&p["observations"]);
}

#[tokio::test]
async fn i1507_a_run_whose_delivery_plan_failed_names_the_messages_that_waited() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let failure = json!({"Error": "RunSessionUnavailable", "Cause": "the bucket did not answer"});
    let ask = json!({"op": "mark-blocked", "runId": RUN, "state": {"failure": failure}});
    op(&mem, ask).await;
    assert_eq!(state(&mem, 1).await, sealed());
    let ended = mem.events_of(EventType::RunCompleted).pop().unwrap();
    four_and_two_more(&ended["observations"]);
}

// ---- a ledger that fails costs no session ----------------------------------------------------------------------------------------

fn throttled() -> run_session::error::RunSessionError {
    run_session::error::RunSessionError::Unavailable("throttled".into())
}

/// Session 1 sealed the run (a worker of an earlier release at its hand-over) and `next-slice` decided for session 2.
async fn sealed_before_session_two() -> Mem {
    let mem = seeded(9_000);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    one.hook.close().await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    mem
}

/// The service's events of kind `messages-closed`.
fn closed_words(mem: &Mem) -> Vec<Value> {
    let mut v = mem.events_of(EventType::RunWaiting);
    v.retain(|p| p["kind"] == json!("messages-closed"));
    v
}

/// The ledger fails once at either call: the same start tries again, and session 2 takes messages.
#[tokio::test]
async fn i1507_a_ledger_that_is_throttled_once_does_not_fail_the_start_and_admission_opens() {
    for call in ["message_worker", "next_session_messages"] {
        let mem = sealed_before_session_two().await;
        mem.fail(call, throttled());
        start_session(&mem, 2).await;
        assert_eq!(admission(&mem).await, Admission::Open, "{call}");
        assert!(closed_words(&mem).is_empty(), "{call}");
    }
}

/// The ledger stays down through the start: session 2 runs, admission stays closed, the run says so, and session 3 opens it.
#[tokio::test]
async fn i1507_a_ledger_that_stays_down_costs_no_session_and_the_next_start_opens_admission() {
    for call in ["message_worker", "next_session_messages"] {
        let mem = sealed_before_session_two().await;
        for _ in 0..4 {
            mem.fail(call, throttled());
        }
        start_session(&mem, 2).await;
        assert_eq!(mem.invocations().len(), 2, "{call}: session 2 was invoked");
        assert_eq!(admission(&mem).await, Admission::Closed, "{call}");
        let told = closed_words(&mem);
        assert_eq!(told.len(), 1, "{call}: {told:?}");
        assert_eq!(told[0]["session"], json!(2), "{call}");
        mem.clear_failures(call);
        next_slice(&mem, 2, handed_over(&mem, 2)).await;
        start_session(&mem, 3).await;
        assert_eq!(admission(&mem).await, Admission::Open, "{call}");
    }
}

/// A stored message item that cannot be read: the same.
#[tokio::test]
async fn i1507_an_unreadable_message_item_costs_no_session() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "m", MessageMode::Next).await.unwrap();
    one.hook.close().await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    use harness_protocol::store::keys;
    let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(1)));
    let mut item = mem.0.msgs.item(&pk, &sk).unwrap();
    item.insert("seq".into(), json!("one"));
    mem.0.msgs.put_raw(item);
    start_session(&mem, 2).await;
    assert_eq!(mem.invocations().len(), 2);
    assert!(mem.ledger().worker(RUN).await.unwrap().is_some());
    assert_eq!(closed_words(&mem).len(), 1);
}

/// The close of the ledger fails after the decision that no session follows: the word that the session ended, or was lost, is written all
/// the same, and the op still fails so that the machine closes the run.
#[tokio::test]
async fn i1507_a_failed_close_does_not_keep_the_end_of_a_session_from_the_runs_events() {
    for (lost_session, kind) in [(false, "session-ended"), (true, "session-lost")] {
        let mem = seeded(4_500);
        start_session(&mem, 1).await;
        let session = if lost_session {
            mem.put_snapshot_t(1, HEAD);
            lost()
        } else {
            handed_over(&mem, 1)
        };
        mem.set_now_ms(T0 + 4_400_000);
        mem.fail("close_messages", throttled());
        let ask = json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session,
            "loop": {"slice": 1, "lost": 0, "empty": 0, "continue": true, "endReason": null}});
        let ask: Op = serde_json::from_value(ask).unwrap();
        assert!(handle(&mem.deps(), &ask).await.is_err(), "{kind}");
        let told = mem.events_of(EventType::RunWaiting);
        assert_eq!(
            told.iter().filter(|p| p["kind"] == json!(kind)).count(),
            1,
            "{kind}: {told:?}"
        );
        assert_eq!(
            handle(&mem.deps(), &ask).await.unwrap()["continue"],
            json!(false)
        );
        assert_eq!(admission(&mem).await, Admission::Closed);
    }
}

/// The delivery plan was made and named no message, and the run ends blocked later: a message that this end rejects is named.
#[tokio::test]
async fn i1507_a_run_blocked_after_its_plan_names_a_message_the_plan_did_not_know() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let state = json!({"plan": {"result": {"deliver": false, "outcome": "stopped_timeout", "observations": []}},
        "failure": {"Error": "Refused", "Cause": "the delivery was refused"}});
    op(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": state}),
    )
    .await;
    let ended = mem.events_of(EventType::RunCompleted).pop().unwrap();
    four_and_two_more(&ended["observations"]);
}

/// The worker's own observations fill the list: the count goes to one that has room for it, and none of them is lost.
#[tokio::test]
async fn i1507_a_full_list_of_observations_still_says_how_many_messages_waited() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let mut session = handed_over(&mem, 1);
    session["turn"].as_object_mut().unwrap().remove("handoff");
    let mut s =
        serde_json::to_value(summary(DirectOutcome::StoppedTimeout, Some("m"), true)).unwrap();
    s["turn"] = json!(1);
    s["git"]["headSha"] = session["turn"]["lastCommitSha"].clone();
    s["git"]["bundleUri"] = session["turn"]["bundleUri"].clone();
    let fact = |text: String| json!({"kind": "last_log_entry_red", "text": text});
    s["observations"] = json!([
        fact("One.".into()),
        fact("Two.".into()),
        fact("Three.".into()),
        fact("x".repeat(299))
    ]);
    mem.put_summary_t(1, &serde_json::from_value(s).unwrap());
    mem.ledger()
        .close(RUN, message_ledger::CloseReason::Finalize)
        .await
        .unwrap();
    let p = plan(&mem, 1, session).await;
    let named = p["observations"].as_array().unwrap();
    assert_eq!(named.len(), 4, "{p}");
    let said = format!("Three. Messages not delivered: 6; `ham say {RUN} --status` lists them");
    assert_eq!(named[2]["text"], json!(said));
}

/// The ledger was opened and only the model switch of a waiting message could not be handed out again: the session starts, and nothing says
/// that the run is closed to messages, because it is not.
#[tokio::test]
async fn i1507_a_model_switch_that_cannot_be_handed_out_again_does_not_call_the_run_closed() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    send(&mem, 1, "on another model", MessageMode::Next)
        .await
        .unwrap();
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    for _ in 0..6 {
        mem.fail("rearm_switch", throttled());
    }
    start_session(&mem, 2).await;
    assert_eq!(mem.invocations().len(), 2);
    assert_eq!(admission(&mem).await, Admission::Open);
    assert!(closed_words(&mem).is_empty(), "{:?}", closed_words(&mem));
}

/// A report session whose close of the ledger failed at every try of its start: the same start closes the run once the session is invoked, so
/// the run accepts no message that no engine will take. An attempt that is asked again after the Agent item moved closes it too.
#[tokio::test]
async fn i1510_a_report_session_that_started_with_the_run_open_closes_it_at_the_next_chance() {
    for invoke_fails in [false, true] {
        let mem = seeded(4_500);
        start_session(&mem, 1).await;
        let _one = Worker::start(&mem).await;
        send(&mem, 1, "no engine follows", MessageMode::Next)
            .await
            .unwrap();
        plan_two(&mem, true, json!([]));
        for _ in 0..3 {
            mem.fail("close_messages", throttled());
        }
        if invoke_fails {
            mem.fail("invoke", throttled());
            let ask = json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2});
            let ask: Op = serde_json::from_value(ask).unwrap();
            assert!(handle(&mem.deps(), &ask).await.is_err());
            assert_eq!(admission(&mem).await, Admission::Open, "TRIGGER PRESENT");
        }
        start_session(&mem, 2).await;
        assert_eq!(admission(&mem).await, Admission::Closed, "{invoke_fails}");
        assert_eq!(state(&mem, 1).await, sealed(), "{invoke_fails}");
    }
}

/// What stays: a ledger that is down for the whole start of a report session costs no session, and the end of that session closes the run.
#[tokio::test]
async fn i1510_a_ledger_that_stays_down_costs_no_report_session_and_its_end_closes_the_run() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let _one = Worker::start(&mem).await;
    send(&mem, 1, "no engine follows", MessageMode::Next)
        .await
        .unwrap();
    plan_two(&mem, true, json!([]));
    for _ in 0..12 {
        mem.fail("close_messages", throttled());
    }
    start_session(&mem, 2).await;
    assert_eq!(mem.invocations().len(), 2);
    mem.clear_failures("close_messages");
    plan(&mem, 2, handed_over(&mem, 2)).await;
    assert_eq!(state(&mem, 1).await, sealed());
}

// ---- the sentence of the memory guard in a prompt that carries a message --------------------------------------------------------------

/// The prompts an engine got, as they were written.
type Wire = Arc<std::sync::Mutex<Vec<String>>>;

/// Runs the real driver for `worker` against an engine that answers its first prompt, during which the user sends message 2, and then works
/// until the session's time limit. The memory guard ended a command before each of the two prompts.
async fn drive_with_a_memory_end(mem: &Mem, worker: &Worker) -> Vec<String> {
    use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (client_w, engine_r) = tokio::io::duplex(1 << 20);
    let (mut engine_w, client_r) = tokio::io::duplex(1 << 20);
    let activity = agentd::acp::Activity::new();
    activity.note_memory_end();
    let wire = Wire::default();
    let (seen, hook, mem, ends) = (
        wire.clone(),
        worker.hook.clone(),
        mem.clone(),
        activity.clone(),
    );
    let epoch = worker.epoch.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let m: Value = serde_json::from_str(&raw).unwrap();
            let result = match m["method"].as_str().unwrap_or_default() {
                "initialize" => json!({"protocolVersion": 1}),
                "session/new" => {
                    json!({"sessionId": epoch, "configOptions": [{"id": "model", "currentValue": MODEL, "options": []}]})
                }
                "session/prompt" => {
                    let text = m["params"]["prompt"][0]["text"].as_str().unwrap();
                    seen.lock().unwrap().push(text.to_string());
                    if seen.lock().unwrap().len() > 1 {
                        continue;
                    }
                    send(&mem, 2, "second words", MessageMode::Next)
                        .await
                        .unwrap();
                    let notices = mem.ledger().notices(RUN).await.unwrap();
                    let notices = notices.into_iter().map(PendingControl::Message);
                    hook.offer(notices.filter_map(|n| notice_of(&n)).collect());
                    ends.note_memory_end();
                    json!({"stopReason": "end_turn", "_meta": {"usage": {"inputTokens": 10, "outputTokens": 5}}})
                }
                _ => continue,
            };
            let reply = json!({"jsonrpc": "2.0", "id": m["id"], "result": result});
            engine_w
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let mut client =
        agentd::acp::AcpClient::new(client_r, client_w).with_activity(activity.clone());
    let hooks = agentd::direct::hooks::Hooks::new(vec![worker.hook.clone() as Arc<dyn DirectHook>]);
    let rec = EventRecorder::new(RUN, "direct");
    let mut collector =
        agentd::direct::collector::DirectCollector::new(rec).with_hooks(hooks.clone());
    let plan = PromptPlan {
        cwd: "/w".into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: HAND_OVER_PROMPT.into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(302),
        silence: Duration::from_secs(900),
        retry: agentd::direct::retry::RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    };
    let run = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe);
    let _ = tokio::time::timeout(Duration::from_secs(6), run).await;
    // The driver's word at the time limit, which this test does not wait for.
    worker.driver_ended();
    wire.lock().unwrap().clone()
}

/// Issue 1511. The memory guard ended a command, so its sentence goes out with the next prompt, which carries a message of the user. The
/// message is acknowledged once, in the turn of that prompt, is not sent again in the same session, and the session after the hand-over does
/// not get it again. The engine reads the guard's sentence as before.
#[tokio::test]
async fn i1511_a_message_in_a_prompt_with_the_memory_guards_sentence_is_delivered_once() {
    let mem = seeded(9_000);
    let gap = vec![(1, "first words", MessageMode::Next)];
    let two = over_a_hand_over(&mem, [vec![], gap, vec![]]).await;
    let mut got = drive_with_a_memory_end(&mem, &two).await;
    let note = agentd::direct::memory_words::ENGINE_NOTE;
    assert!(got[0].ends_with(note), "TRIGGER PRESENT: {}", got[0]);
    two.hook.flush().await;
    let after_first = [state(&mem, 1).await.0, state(&mem, 2).await.0];
    two.end(&timed_out()).await;
    next_slice(&mem, 2, handed_over(&mem, 2)).await;
    start_session(&mem, 3).await;
    let three = Worker::start(&mem).await;
    got.extend(three.first_prompt().await);
    for text in ["first words", "second words"] {
        let times = got.iter().filter(|p| p.contains(text)).count();
        assert_eq!(times, 1, "{text}: {got:#?}");
    }
    assert_eq!(after_first, [MessageState::Delivered; 2]);
}

// ---- the first question of a later session is cut off --------------------------------------------------------------------------------

/// [`Routes`] whose claim number `hangs` is applied and never answered.
struct CutOff {
    routes: Routes,
    claims: std::sync::atomic::AtomicU32,
    hangs: u32,
}

impl Transport for CutOff {
    fn post<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            let answer = self.routes.post(path, body).await;
            if path == "/internal/message-claim" {
                let n = self
                    .claims
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                if n == self.hangs {
                    std::future::pending::<()>().await;
                }
            }
            answer
        })
    }
}

/// The question before the first prompt of session 2 is cut off after the ledger applied one, two or three of its claims, the last of them
/// with no answer. Five messages wait. Each goes out exactly once: in session 2 when that goes on, in session 3 when session 2 hands over at
/// once.
#[tokio::test]
async fn i1510_a_first_question_that_is_cut_off_after_some_claims_loses_and_repeats_nothing() {
    for hangs in 1..=3 {
        for goes_on in [true, false] {
            let case = format!("claim {hangs} hangs, session 2 goes on {goes_on}");
            let mem = seeded(9_000);
            start_session(&mem, 1).await;
            let one = Worker::start(&mem).await;
            let texts: Vec<String> = (1..=5).map(|n| format!("words number {n}")).collect();
            for (n, text) in (1..).zip(&texts) {
                send(&mem, n, text, MessageMode::Next).await.unwrap();
            }
            one.driver_ended();
            one.end(&timed_out()).await;
            next_slice(&mem, 1, handed_over(&mem, 1)).await;
            start_session(&mem, 2).await;
            let routes = Arc::new(CutOff {
                routes: Routes(mem.0.msgs.clone()),
                claims: Default::default(),
                hangs,
            });
            let mut settings = Settings::for_tests();
            settings.store_timeout = Duration::from_millis(500);
            let two = Worker::start_over(&mem, routes, settings).await;
            two.hand_out(&mem).await;
            let first = two.first_prompt().await;
            // The first claim has a bound of its own, after which the question may go on; any later one is cut off with the question.
            assert!(hangs == 1 || first.is_none(), "TRIGGER PRESENT: {case}");
            let page = mem.ledger().list(RUN).await.unwrap();
            let claimed =
                |m: &&harness_protocol::messages::MessageView| m.state == MessageState::Dispatching;
            let claimed = page.messages.iter().filter(claimed).count();
            assert!(claimed >= 1, "TRIGGER PRESENT: {case}");
            let mut got = Vec::new();
            if goes_on {
                let first = first.unwrap_or_else(|| HAND_OVER_PROMPT.to_string());
                two.sent(1, &first).await;
                got.push(first);
                two.hook.on_event(&Event::PromptWritten { no: 1 });
                for no in 2..12 {
                    two.hand_out(&mem).await;
                    let TurnVote::Prompt(text) = two.turn_end().await else {
                        break;
                    };
                    two.sent(no, &text).await;
                    got.push(text);
                }
            }
            two.driver_ended();
            two.end(&timed_out()).await;
            next_slice(&mem, 2, handed_over(&mem, 2)).await;
            start_session(&mem, 3).await;
            let three = Worker::start(&mem).await;
            three.hand_out(&mem).await;
            if let Some(p) = three.first_prompt().await {
                three.sent(1, &p).await;
                got.push(p);
            }
            for (n, text) in (1..).zip(&texts) {
                let times: usize = got.iter().map(|p| p.matches(text.as_str()).count()).sum();
                assert_eq!(times, 1, "{case}: {text}: {got:#?}");
                assert_eq!(state(&mem, n).await.0, MessageState::Delivered, "{case}");
            }
        }
    }
}

/// The report session was invoked and its start failed after that: the start that is asked again closes the run too.
#[tokio::test]
async fn i1510_a_report_session_whose_start_failed_after_the_invoke_is_closed_by_the_retry() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let _one = Worker::start(&mem).await;
    send(&mem, 1, "no engine follows", MessageMode::Next)
        .await
        .unwrap();
    plan_two(&mem, true, json!([]));
    for _ in 0..3 {
        mem.fail("close_messages", throttled());
    }
    for _ in 0..2 {
        mem.fail("set_active_run_phase", throttled());
    }
    let ask = json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2});
    let ask: Op = serde_json::from_value(ask).unwrap();
    assert!(handle(&mem.deps(), &ask).await.is_err());
    assert_eq!(admission(&mem).await, Admission::Open, "TRIGGER PRESENT");
    start_session(&mem, 2).await;
    assert_eq!(admission(&mem).await, Admission::Closed);
    assert_eq!(state(&mem, 1).await, sealed());
}

/// One stored message cannot be read at a hand-over that left the run open: the other messages go out in the next session's first prompt.
#[tokio::test]
async fn i1510_a_bad_message_at_a_hand_over_does_not_hold_the_others_back() {
    let mem = seeded(4_500);
    start_session(&mem, 1).await;
    let one = Worker::start(&mem).await;
    for (n, text) in [(1, "first words"), (2, "bad"), (3, "third words")] {
        send(&mem, n, text, MessageMode::Next).await.unwrap();
    }
    one.driver_ended();
    one.end(&timed_out()).await;
    next_slice(&mem, 1, handed_over(&mem, 1)).await;
    use harness_protocol::store::keys;
    let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(2)));
    let mut item = mem.0.msgs.item(&pk, &sk).unwrap();
    item.insert("seq".into(), json!("two"));
    mem.0.msgs.put_raw(item);
    start_session(&mem, 2).await;
    assert!(closed_words(&mem).is_empty(), "{:?}", closed_words(&mem));
    let two = Worker::start(&mem).await;
    let prompt = two.first_prompt().await.expect("the prompt carries them");
    assert!(prompt.contains("first words") && prompt.contains("third words"));
    two.sent(1, &prompt).await;
    for n in [1, 3] {
        assert_eq!(state(&mem, n).await.0, MessageState::Delivered, "{n}");
    }
}

/// The plan named four of six messages and said that there are two more; the last event of the run says the same, once.
#[tokio::test]
async fn i1510_the_last_event_counts_the_messages_the_plan_left_out_once() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let p = plan(&mem, 1, handed_over(&mem, 1)).await;
    four_and_two_more(&p["observations"]);
    let ask = json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}});
    op(&mem, ask).await;
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    four_and_two_more(&told["observations"]);
}

/// The bad message is the fourth of six, so it carries the count in the plan. A run that is blocked later names the messages anew, and the
/// count stands once.
#[tokio::test]
async fn i1510_a_run_blocked_after_its_plan_counts_the_messages_left_out_once() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    use harness_protocol::store::keys;
    let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(4)));
    let mut item = mem.0.msgs.item(&pk, &sk).unwrap();
    item.insert("acceptedAt".into(), json!(4));
    mem.0.msgs.put_raw(item);
    let p = plan(&mem, 1, handed_over(&mem, 1)).await;
    four_and_two_more(&p["observations"]);
    let state = json!({"plan": {"result": p}, "failure": {"Error": "Refused", "Cause": "the delivery was refused"}});
    let ask = json!({"op": "mark-blocked", "runId": RUN, "state": state});
    op(&mem, ask).await;
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    let counts = told["observations"]
        .to_string()
        .matches(" more; `ham say")
        .count();
    assert_eq!(counts, 1, "{told}");
}

/// The worker's own observations filled the plan's list, so the count stands behind one of them; the last event has it once too.
#[tokio::test]
async fn i1510_a_count_behind_the_workers_own_observation_stands_once() {
    let mem = seeded(4_500);
    six_wait(&mem).await;
    let mut p = plan(&mem, 1, handed_over(&mem, 1)).await;
    let fact = |text: String| json!({"kind": "last_log_entry_red", "text": text});
    let counted = format!("Four. Messages not delivered: 6; `ham say {RUN} --status` lists them");
    p["observations"] = json!([
        fact("One.".into()),
        fact("Two.".into()),
        fact("Three.".into()),
        fact(counted.clone())
    ]);
    let ask = json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}});
    op(&mem, ask).await;
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    assert_eq!(told["observations"][3]["text"], json!(counted), "{told}");
}
