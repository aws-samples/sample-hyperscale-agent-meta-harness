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
    DirectHook, Event, HookEnv, PromptSent, SessionStarted, Shutdown, TurnEnd, TurnVote,
};
use agentd::direct::messages::http::{HttpMessageStore, Transport, new_generation, notice_of};
use agentd::direct::messages::{MessagesHook, Settings, Wiring};
use agentd::events::{EventRecorder, TurnControls};
use agentd::logging::MemoryLog;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{DirectInvocationRequest, DirectOutcome, s3};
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

fn mid(n: u32) -> String {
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
struct Worker {
    hook: Arc<MessagesHook>,
    env: HookEnv,
    epoch: String,
}

fn raw(watched: Watched<Result<PromptDone, agentd::acp::AcpError>>) -> RawEnd {
    RawEnd {
        watched,
        cancel_sent: false,
        message: "Worked on pct(a, b).".into(),
        setup_error: None,
    }
}

fn timed_out() -> Classified {
    classify(&raw(Watched::TimedOut))
}

fn done_raw() -> RawEnd {
    raw(Watched::Done(Ok(PromptDone {
        stop_reason: "end_turn".into(),
        usage: None,
    })))
}

impl Worker {
    /// The worker the newest invocation starts, with its engine's session reported.
    async fn start(mem: &Mem) -> Worker {
        let body = mem.invocations().pop().expect("a session was invoked");
        let req: DirectInvocationRequest = serde_json::from_value(body).unwrap();
        let log = MemoryLog::new();
        let app =
            agentd::server::App::new(agentd::config::Config::from_vars(|_| None), log.clone());
        let rec = EventRecorder::new(RUN, "direct");
        let (controls, _) = TurnControls::new();
        let env = HookEnv::new(&app, &req, &rec, &controls);
        let routes = Arc::new(Routes(mem.0.msgs.clone()));
        let store = HttpMessageStore::new(routes, RUN, "direct", &new_generation());
        let hook = MessagesHook::new(Arc::new(store), Settings::for_tests());
        hook.bind(Wiring::new(env.ctl.clone(), controls.subscribe(), log).with_events(rec));
        let epoch = format!("engine-session-{}", req.turn);
        hook.on_event(&Event::SessionStarted(SessionStarted {
            session_id: &epoch,
            number: 1,
            response: &json!({}),
            cwd: "/w",
            trigger: None,
        }));
        hook.flush().await;
        Worker { hook, env, epoch }
    }

    /// The events answer: the notices of the pending messages.
    async fn hand_out(&self, mem: &Mem) {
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
    async fn sent(&self, no: u32, text: &str) {
        self.hook.on_event(&Event::PromptSent(PromptSent {
            no,
            session_id: &self.epoch,
            text,
            origin: None,
        }));
        self.hook.flush().await;
    }

    /// The end sequence: the module is told how the session ended.
    async fn end(&self, classified: &Classified) {
        let end = Shutdown {
            env: &self.env,
            classified,
        };
        self.hook.on_shutdown(&end).await;
    }
}

fn seeded(max_run_s: u32) -> Mem {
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

async fn op(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

async fn start_session(mem: &Mem, slice: u32) {
    op(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": format!("t{slice}"), "staged": staged(), "slice": slice}),
    )
    .await;
}

/// What the session limit leaves: the work of session `n` at a head of its own, its summary and its turn-complete with `handoff`.
fn handed_over(mem: &Mem, n: u32) -> Value {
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

fn lost() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": ""}})
}

async fn next_slice(mem: &Mem, n: u32, session: Value) -> Value {
    op(
        mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session,
            "loop": {"slice": n, "lost": 0, "empty": 0, "continue": true, "endReason": null}}),
    )
    .await
}

async fn send(mem: &Mem, n: u32, text: &str, mode: MessageMode) -> Result<(), LedgerError> {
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

async fn plan(mem: &Mem, slice: u32, session: Value) -> Value {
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
