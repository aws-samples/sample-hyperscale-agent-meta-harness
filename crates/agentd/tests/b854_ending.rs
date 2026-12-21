//! The notice of an end (`src/events.rs`, `spawn_flusher_ending`, `send_ending`), held by order and count.
//!
//! When agentd is asked to end while the engine works, it tells the service at once: one heartbeat with `ending: true` and the run's
//! completion key, after what is buffered of the events. A notice that fails is sent again, at most `ENDING_NOTICE_TRIES` (5) times,
//! `ENDING_NOTICE_PAUSE` (1 s) apart. A turn that is in its end sequence sends none: its turn-complete is near.
//!
//! Issue 932: the tests before these failed on a crowded machine because of limits of their own, never the product's. Every working
//! turn had a limit of 15 s, which the product counts from the moment it took the invocation, and a slow setup or a slow start of a
//! second session used it up before the test asked; and the end-sequence test read `/ping` in a window that closed when the turn
//! ended. These tests hold no wall-clock bound:
//! - the pause, the count and the order of the notice are read on the paused clock of a tokio runtime, a clock the test controls,
//!   through the product's flusher and a stand-in sink (the tests named `i932_the_flusher_*`);
//! - a whole turn's engine is stepped (`FAKE_ACP_STEP_FILE`): it holds its answer to the prompt until the test lets it go, so the
//!   engine works until the test ends the turn, and the turn's limit (`TURN_LIMIT_S`) is never what ends it;
//! - every wait ends on the event it waits for, or on the end of the turn, which fails the test with the turn's result;
//! - the end sequence is held open by the test: the command of the report step (the clean-checkout report of the delivered head,
//!   after the bundle is uploaded) waits until the test lets it go, and the test reads that the turn had not ended after each step it
//!   holds to.
//!
//! In the whole-turn tests the request to end is made as the handler of a termination signal makes it (`Ending::ask`), in the process
//! of the test. One test sends a real `agentd serve` process the signal itself.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::events::{
    ENDING_NOTICE_PAUSE, ENDING_NOTICE_TRIES, EventRecorder, EventSink, Flusher, TurnControls,
    spawn_flusher_ending,
};
use agentd::logging::MemoryLog;
use agentd::server::Ending;
use direct_support::{Direct, Opts, RUN, first_process_possible};
use harness_protocol::api::internal::{EventsBatchRequest, EventsBatchResponse, HeartbeatRequest};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::{InvocationResponse, PingStatus, TurnOutcome};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

// ---- the product's flusher on the paused clock ----------------------------------------------------------------------------------

/// One call the flusher made of the stand-in sink: an events post with its number of events, or a heartbeat.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Events(usize),
    Beat(HeartbeatRequest),
}

/// How the stand-in answers the notice of an end: the first `Fail(n)` fail with a 503 (`u32::MAX`: every one); `Fenced`: a 409.
#[derive(Clone, Copy, Debug)]
enum Answer {
    Fail(u32),
    Fenced,
}

struct Sink {
    calls: Mutex<Vec<(Instant, Call)>>,
    answer: Mutex<Answer>,
}

impl Sink {
    fn calls(&self) -> Vec<(Instant, Call)> {
        self.calls.lock().unwrap().clone()
    }

    /// When each notice of an end came, in order.
    fn notices(&self) -> Vec<Instant> {
        self.calls()
            .into_iter()
            .filter(|(_, c)| matches!(c, Call::Beat(b) if b.ending == Some(true)))
            .map(|(t, _)| t)
            .collect()
    }
}

impl EventSink for Sink {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        let n = batch.events.len();
        self.calls
            .lock()
            .unwrap()
            .push((Instant::now(), Call::Events(n)));
        Box::pin(async move {
            Ok(EventsBatchResponse {
                accepted: u32::try_from(n).unwrap(),
                pending: Vec::new(),
                reminted: Default::default(),
            })
        })
    }

    fn heartbeat<'a>(&'a self, req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        let ending = req.ending == Some(true);
        self.calls
            .lock()
            .unwrap()
            .push((Instant::now(), Call::Beat(req)));
        let mut answer = self.answer.lock().unwrap();
        let said = match (*answer, ending) {
            (_, false) | (Answer::Fail(0), true) => Ok(()),
            (Answer::Fail(n), true) => {
                if n != u32::MAX {
                    *answer = Answer::Fail(n - 1);
                }
                Err("/internal/heartbeat returned 503".to_string())
            }
            (Answer::Fenced, true) => Err("/internal/heartbeat returned 409".to_string()),
        };
        Box::pin(async move { said })
    }
}

/// The product's flusher of turn 1, with a stand-in sink that answers the notice as `answer` says, events every 30 s and a heartbeat
/// every hour, so that every call in the first minutes of a test is one the notice or an event asked for.
struct Flushing {
    rec: Arc<EventRecorder>,
    sink: Arc<Sink>,
    log: Arc<MemoryLog>,
    ending: Arc<Ending>,
    flusher: Flusher,
}

fn flushing(answer: Answer) -> Flushing {
    let rec = EventRecorder::new("r1", "direct");
    let sink = Arc::new(Sink {
        calls: Mutex::new(Vec::new()),
        answer: Mutex::new(answer),
    });
    let log = MemoryLog::new();
    let ending = Arc::new(Ending::default());
    let (controls, _) = TurnControls::new();
    let flusher = spawn_flusher_ending(
        rec.clone(),
        sink.clone(),
        Duration::from_secs(30),
        Duration::from_secs(3_600),
        1,
        log.clone(),
        controls,
        Some(ending.clone()),
    );
    Flushing {
        rec,
        sink,
        log,
        ending,
        flusher,
    }
}

/// The time from each notice to the next.
fn gaps(times: &[Instant]) -> Vec<Duration> {
    times.windows(2).map(|w| w[1] - w[0]).collect()
}

/// The tries of a notice that fails every time: `ENDING_NOTICE_TRIES` of them, each `ENDING_NOTICE_PAUSE` after the one before by the
/// paused clock, each logged with its number; none after the last, and the flusher's own posts go on.
#[tokio::test(start_paused = true)]
async fn i932_the_flusher_tries_a_notice_that_always_fails_five_times_one_pause_apart_and_no_sixth()
{
    let f = flushing(Answer::Fail(u32::MAX));
    // The engine works: a copy task watches.
    let _watch = f.ending.watch();
    tokio::time::sleep(Duration::from_millis(1)).await;
    let asked = Instant::now();
    f.ending.ask();
    // Far past the last try by the product's own numbers, on a clock that only the timers move.
    tokio::time::sleep(ENDING_NOTICE_PAUSE * (ENDING_NOTICE_TRIES + 5)).await;
    let notices = f.sink.notices();
    assert_eq!(
        notices.len(),
        usize::try_from(ENDING_NOTICE_TRIES).unwrap(),
        "{:?}",
        f.sink.calls()
    );
    assert_eq!(notices[0], asked, "the first try goes out at the request");
    assert_eq!(
        gaps(&notices),
        vec![ENDING_NOTICE_PAUSE; usize::try_from(ENDING_NOTICE_TRIES).unwrap() - 1],
        "the tries are one pause apart"
    );
    let lines = f.log.lines();
    for n in 1..=ENDING_NOTICE_TRIES {
        let line = format!("ending notice failed (try {n} of {ENDING_NOTICE_TRIES})");
        assert_eq!(
            lines.iter().filter(|l| l.contains(&line)).count(),
            1,
            "{line}: {lines:?}"
        );
    }
    f.flusher.stop().await;
}

/// A notice that fails twice is taken at the third try, two pauses after the request, and is not sent again; a notice answered 409 (the
/// service fenced the session) is sent once.
#[tokio::test(start_paused = true)]
async fn i932_the_flusher_stops_trying_at_the_try_that_was_taken_and_at_a_409() {
    for (answer, tries) in [
        (Answer::Fail(2), 3),
        (Answer::Fail(0), 1),
        (Answer::Fenced, 1),
    ] {
        let f = flushing(answer);
        let _watch = f.ending.watch();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let asked = Instant::now();
        f.ending.ask();
        tokio::time::sleep(ENDING_NOTICE_PAUSE * (ENDING_NOTICE_TRIES + 5)).await;
        let notices = f.sink.notices();
        assert_eq!(notices.len(), tries, "{answer:?}: {:?}", f.sink.calls());
        assert_eq!(
            notices.last().copied().unwrap() - asked,
            ENDING_NOTICE_PAUSE * (u32::try_from(tries).unwrap() - 1),
            "{answer:?}: the try that was taken came that many pauses after the request"
        );
        f.flusher.stop().await;
    }
}

/// The notice goes out after what is buffered: the events recorded before the request are posted first, and the notice is the next
/// heartbeat. A request that comes while no copy task watches waits for one; the
/// notice goes out when one does, and a second request sends no second notice.
#[tokio::test(start_paused = true)]
async fn i932_the_flusher_posts_the_buffered_events_then_one_notice_once_the_engine_works() {
    let f = flushing(Answer::Fail(0));
    tokio::time::sleep(Duration::from_millis(1)).await;
    let polls = f.sink.calls().len();
    // Asked before the engine works: nothing is told, however long it waits.
    f.ending.ask();
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(f.sink.notices().is_empty(), "{:?}", f.sink.calls());
    // Three events are buffered, then the engine works.
    for i in 0..3 {
        f.rec.record(EventType::TurnProgress, json!({"n": i}));
    }
    let watch = f.ending.watch();
    // The flusher looks at its next pass: a tick of its timer, which the paused clock reaches.
    tokio::time::sleep(Duration::from_secs(31)).await;
    let calls = f.sink.calls();
    let notice = calls
        .iter()
        .position(|(_, c)| matches!(c, Call::Beat(b) if b.ending == Some(true)))
        .expect("a notice");
    assert!(
        calls[polls..notice]
            .iter()
            .any(|(_, c)| *c == Call::Events(3)),
        "the three events were posted before the notice: {calls:?}"
    );
    let Call::Beat(beat) = &calls[notice].1 else {
        unreachable!()
    };
    assert_eq!(
        (
            beat.run_id.as_str(),
            beat.agent_id.as_str(),
            beat.turn,
            beat.ending
        ),
        ("r1", "direct", 1, Some(true))
    );
    // Asked again: no second notice, and a watcher that comes and goes changes nothing.
    f.ending.ask();
    drop(watch);
    let _again = f.ending.watch();
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(f.sink.notices().len(), 1, "{:?}", f.sink.calls());
    f.flusher.stop().await;
}

// ---- whole turns, in the process of the test -------------------------------------------------------------------------------------

/// The limit of a whole turn of these tests. The test ends every turn itself; the limit only ends a turn of a product that never does
/// what a wait waits for, so that such a test fails ("the turn ended first") and does not hang. The slowest start of a turn seen under
/// a crowd of load 1,200 took 17 s.
const TURN_LIMIT_S: u32 = 300;

/// What the step file holds while the engine holds its answer to the prompt, and once it may answer (`FAKE_ACP_STEP_FILE`).
const HOLD: &str = "0\n";
const GO_ON: &str = "1000000\n";

/// A session whose engine has its prompt and holds its answer until the test writes `GO_ON` to `steps`, and whose flusher posts on a
/// timer of 30 s: an events post during the test is one that an event or the notice asked for.
fn working(steps: &std::path::Path) -> Opts {
    std::fs::write(steps, HOLD).unwrap();
    Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        timeout_s: TURN_LIMIT_S,
        edit_cfg: Some(Box::new(|cfg| {
            cfg.direct.events_every = Duration::from_secs(30);
        })),
        ..Opts::default()
    }
}

/// The turn's result, when the turn has ended.
fn ended(d: &Direct) -> Option<String> {
    std::fs::read_to_string(d.result_path()).ok()
}

/// Waits until `done` holds. The turn may not end first: a turn that ended fails the test with `what` and its result. No wall-clock
/// limit is a part of the wait; a turn that never ends is ended by its limit, `TURN_LIMIT_S`.
async fn until(d: &Direct, what: &str, mut done: impl FnMut() -> bool) {
    loop {
        let result = ended(d);
        if done() {
            return;
        }
        if let Some(result) = result {
            panic!("{what}: the turn ended first: {result}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Starts the turn and waits until the engine works: it has its prompt, and a copy task watches.
async fn start_working(d: &Direct) {
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    until(d, "the engine got its prompt", || {
        !d.prompts_received().is_empty() && d.app.ending.watched()
    })
    .await;
}

/// Lets the engine answer and waits for the turn's result.
async fn go_on(d: &Direct, steps: &std::path::Path) -> InvocationResponse {
    std::fs::write(steps, GO_ON).unwrap();
    d.wait_result().await
}

/// Waits for three plain heartbeats after this call. The flusher takes one of its arms per pass and a request to end is an arm that
/// stays ready, so by the third heartbeat it has taken the request up: a notice that the request asked for has gone out by then.
async fn three_heartbeats(d: &Direct, what: &str) {
    let beats = d.aws.heartbeats().len();
    until(d, what, || d.aws.heartbeats().len() >= beats + 3).await;
}

/// The completion key that the events of the run carried.
fn events_key(d: &Direct) -> String {
    d.aws
        .completion_keys()
        .into_iter()
        .find_map(|(path, key)| (path == "/internal/events").then_some(key))
        .flatten()
        .expect("the events carry the run's completion key")
}

#[tokio::test(flavor = "multi_thread")]
async fn i932_a_termination_signal_while_the_engine_works_sends_one_ending_heartbeat_with_the_key_after_the_events()
 {
    let dir = common::scratch("b854-steps");
    let steps = dir.join("steps");
    let d = Direct::start(working(&steps)).await;
    start_working(&d).await;
    assert!(
        d.aws.ending_notices().is_empty(),
        "no notice while nobody asked agentd to end"
    );
    let posts_before = d.aws.batches().len();
    d.app.ending.ask();
    until(&d, "the notice", || !d.aws.ending_notices().is_empty()).await;
    let (beat, key, posts_at) = d.aws.ending_notices()[0].clone();
    assert_eq!(
        (
            beat.run_id.as_str(),
            beat.agent_id.as_str(),
            beat.turn,
            beat.ending
        ),
        (RUN, "direct", 1, Some(true))
    );
    // It carries the key the guarded routes carry.
    assert_eq!(key, Some(events_key(&d)));
    assert!(
        posts_at > posts_before,
        "what was buffered was posted before the notice: {posts_at} posts at the notice, {posts_before} before the request"
    );
    // A plain heartbeat is the request it always was: the rig's heartbeat comes every 300 ms while the engine works.
    until(&d, "a plain heartbeat", || !d.aws.heartbeats().is_empty()).await;
    assert!(d.aws.heartbeats().iter().all(|h| h.ending.is_none()));
    // A second request to end sends no second notice: the same flusher sends the plain heartbeats, and three of them after the
    // request come after any notice that request would have sent.
    d.app.ending.ask();
    three_heartbeats(&d, "three plain heartbeats after the second request").await;
    assert_eq!(
        d.aws.ending_notices().len(),
        1,
        "one notice for the session"
    );
    let resp = go_on(&d, &steps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.aws.ending_notices().len(),
        1,
        "one notice for the session"
    );
    d.wait_healthy().await;
    assert!(
        !d.app.ending.watched(),
        "nothing watches after the turn: the flusher never counted as a copy task"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i932_a_notice_that_fails_is_sent_again_and_at_most_five_times_while_the_engines_work() {
    let dir = common::scratch("b854-steps");
    let (taken_steps, never_steps) = (dir.join("taken"), dir.join("never"));
    let taken_third = Direct::start(working(&taken_steps)).await;
    let never_taken = Direct::start(working(&never_steps)).await;
    start_working(&taken_third).await;
    start_working(&never_taken).await;
    taken_third.aws.fail_ending_notices(2);
    never_taken.aws.fail_ending_notices(u32::MAX);
    taken_third.app.ending.ask();
    never_taken.app.ending.ask();
    // Two tries fail and the third is taken; every try of the other fails. Both engines still work, so each wait ends on what the
    // product does or fails on the end of a turn. The product logs each failed try as `try <n> of <tries>`: the session whose
    // tries all fail is waited for until its log names its last try, the other until a notice was taken after its failures.
    let last_try = |d: &Direct| {
        d.log.lines().iter().any(|l| {
            l.split_once("ending notice failed (try ")
                .and_then(|(_, rest)| rest.split_once(')'))
                .and_then(|(n, _)| n.split_once(" of "))
                .is_some_and(|(n, of)| n == of)
        })
    };
    let failed_tries = |d: &Direct| {
        d.log
            .lines()
            .iter()
            .filter(|l| l.contains("ending notice failed (try "))
            .count()
    };
    until(&never_taken, "the line of the last try", || {
        last_try(&never_taken)
    })
    .await;
    until(
        &taken_third,
        "a notice taken after the failed tries",
        || {
            last_try(&taken_third)
                || (failed_tries(&taken_third) == 2 && taken_third.aws.ending_notices().len() == 3)
        },
    )
    .await;
    assert_eq!(
        never_taken.aws.ending_notices().len(),
        5,
        "five tries: {:?}",
        never_taken.log.lines()
    );
    assert!(
        never_taken
            .log
            .lines()
            .iter()
            .any(|l| l.contains("ending notice failed (try 5 of 5)")),
        "{:?}",
        never_taken.log.lines()
    );
    assert_eq!(
        (
            failed_tries(&taken_third),
            taken_third.aws.ending_notices().len()
        ),
        (2, 3),
        "two tries failed and the third was taken: {:?}",
        taken_third.log.lines()
    );
    // The sessions go on to their ends either way; no further try came while they did (the pause between the tries and the count
    // after the last are held on the paused clock, `i932_the_flusher_*`).
    assert_eq!(
        go_on(&never_taken, &never_steps).await.outcome,
        TurnOutcome::Completed
    );
    go_on(&taken_third, &taken_steps).await;
    assert_eq!(never_taken.aws.ending_notices().len(), 5);
    assert_eq!(
        taken_third.aws.ending_notices().len(),
        3,
        "a notice that was taken is not sent again"
    );
}

/// Whether the report step of the turn has started a command (its `turn.progress` event of kind `report`, state `running`).
fn report_running(d: &Direct) -> bool {
    d.aws.events().iter().any(|(t, v)| {
        *t == EventType::TurnProgress && v["kind"] == "report" && v["state"] == "running"
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn i932_a_signal_in_the_end_sequence_that_the_test_holds_sends_no_ending_heartbeat() {
    // The end sequence is held by the test: the clean-checkout report of the delivered head runs the run's own test command, which
    // waits until the file `go` is there. The test writes it; the step's limit is the turn's, so no limit of the product ends the wait.
    let dir = common::scratch("b854-end");
    let go = dir.join("go");
    let d = Direct::start(Opts {
        timeout_s: TURN_LIMIT_S,
        test_command: Some(format!(
            "sh -c 'until [ -e {} ]; do sleep 0.05; done'\n",
            go.display()
        )),
        report_step_s: Some(TURN_LIMIT_S),
        ..Opts::default()
    })
    .await;
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    until(&d, "the report's command", || report_running(&d)).await;
    // The trigger: the turn is in its end sequence. The prompt phase is over, so no copy task watches, and the turn has not ended:
    // the bundle is uploaded and the report's command waits for the test.
    assert!(!d.app.ending.watched());
    assert_eq!(d.ping().await, PingStatus::HealthyBusy);
    assert!(
        d.aws.complete().is_empty() && ended(&d).is_none(),
        "turn-complete is still to come"
    );
    d.app.ending.ask();
    // The flusher runs while the end sequence waits (the rig's heartbeat comes every 300 ms): a notice that the request asked for
    // goes out before the third plain heartbeat after it.
    three_heartbeats(&d, "three plain heartbeats after the request").await;
    assert!(
        !go.exists() && ended(&d).is_none(),
        "the end sequence still waits for the test"
    );
    std::fs::write(&go, "").unwrap();
    let resp = d.wait_result().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(
        d.aws.ending_notices().is_empty(),
        "a turn that is ending says so with its turn-complete: {:?}",
        d.aws.ending_notices()
    );
    assert_eq!(d.aws.complete().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn i932_a_request_to_end_that_came_before_the_engine_worked_is_told_once_it_works() {
    let dir = common::scratch("b854-steps");
    let steps = dir.join("steps");
    let d = Direct::start(working(&steps)).await;
    // The request comes while no turn runs: nothing works, so nothing is told yet.
    d.app.ending.ask();
    assert!(d.aws.ending_notices().is_empty());
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    // Until the engine works, no notice: every look of the test sees either no notice or an engine that works.
    until(&d, "the engine got its prompt", || {
        assert!(
            d.aws.ending_notices().is_empty() || d.app.ending.watched(),
            "a notice came before the engine worked"
        );
        !d.prompts_received().is_empty() && d.app.ending.watched()
    })
    .await;
    until(&d, "the notice", || !d.aws.ending_notices().is_empty()).await;
    go_on(&d, &steps).await;
    let notices = d.aws.ending_notices();
    assert_eq!(notices.len(), 1, "one notice for the session");
    assert_eq!(notices[0].0.ending, Some(true));
    assert!(notices[0].1.is_some(), "with the run's completion key");
}

/// The same with a real process and a real signal: `agentd serve` runs as the entry point of a session's machine runs it, its engine
/// works, and the `kill` program sends it the termination signal that a stop of the session sends. agentd is the first process of a
/// process-id namespace of its own, as in a session's microVM: it runs on after the signal, so a second signal can be sent and the
/// turn goes to its end when the test lets the engine answer.
///
/// A machine that cannot make such a namespace does not run the test and says so, as the tests of the copy at a stop do
/// (`b823_stop_copy.rs`). A plain process is not what a session's machine runs: it ends once its copy is saved, so the notice would
/// have to win a race against that exit. The request to end itself is covered on every machine by the tests above, in the process
/// of the test.
#[tokio::test(flavor = "multi_thread")]
async fn i932_a_termination_signal_to_the_agentd_process_sends_one_ending_heartbeat_with_the_key_after_the_events()
 {
    if !first_process_possible() {
        eprintln!(
            "SKIPPED: this machine cannot start a process as the first one of a process-id namespace (unshare --user --pid --fork)"
        );
        return;
    }
    let dir = common::scratch("b854-steps");
    let steps = dir.join("steps");
    let d = Direct::start_process(Opts {
        first_process: true,
        ..working(&steps)
    })
    .await;
    let agentd = d.process.as_ref().unwrap();
    assert_eq!(
        agentd.own_pid(),
        Some(1),
        "TRIGGER PRESENT: agentd is process 1 of its own namespace"
    );
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    until(&d, "the engine got its prompt", || {
        !d.prompts_received().is_empty()
    })
    .await;
    assert!(
        d.aws.ending_notices().is_empty(),
        "no notice while nobody asked agentd to end"
    );
    let posts_before = d.aws.batches().len();
    // The copy task of the turn watches from before the prompt is written (`start_snapshots` takes the watch before the first prompt),
    // so the engine works when the signal comes.
    agentd.signal("TERM");
    until(&d, "the notice", || !d.aws.ending_notices().is_empty()).await;
    let log = agentd.log_text();
    assert!(
        log.contains("termination signal SIGTERM"),
        "TRIGGER PRESENT: the request to end came from the signal: {log}"
    );
    let (beat, key, posts_at) = d.aws.ending_notices()[0].clone();
    assert_eq!(
        (
            beat.run_id.as_str(),
            beat.agent_id.as_str(),
            beat.turn,
            beat.ending
        ),
        (RUN, "direct", 1, Some(true))
    );
    assert_eq!(key, Some(events_key(&d)));
    assert!(
        posts_at > posts_before,
        "what was buffered was posted before the notice: {posts_at} posts at the notice, {posts_before} before the signal"
    );
    // The first process of its machine runs on: a second signal sends no second notice. The process says it runs on after each
    // signal; once it has said so twice and sent a plain heartbeat after that, a second notice would have gone out.
    let runs_on = "first process of its machine and runs on";
    until(&d, "the line of the first signal", || {
        agentd.log_text().matches(runs_on).count() >= 1
    })
    .await;
    agentd.signal("TERM");
    until(&d, "the line of the second signal", || {
        agentd.log_text().matches(runs_on).count() >= 2
    })
    .await;
    three_heartbeats(&d, "three plain heartbeats after the second signal").await;
    assert!(agentd.alive(), "process 1 runs on after the signal");
    assert_eq!(
        d.aws.ending_notices().len(),
        1,
        "one notice for the session"
    );
    let resp = go_on(&d, &steps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.aws.ending_notices().len(),
        1,
        "one notice for the session"
    );
}
