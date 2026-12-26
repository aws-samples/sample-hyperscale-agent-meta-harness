//! Issue 1512: a run the user cancelled says so, whatever the engine answers. The order of the cancel and the engine's error decides, as
//! agentd recorded it when it read the answer, never the text of the error. The scripted engine and the paused clock of
//! `direct_failover.rs`: the engine never reads the cancel, so its answer comes when the script says. The order beside a waiting message,
//! and an error that came before the cancel, are in `i1512_cancel_beside_a_message.rs`.
#![allow(clippy::unwrap_used)]

use crate::direct_failover::{Run, Script, Step, done, drive, drive_with, four, plan};

use agentd::acp::{AcpClient, AcpError, Activity};
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, run_direct_prompt};
use agentd::direct::failover::{FailoverPlan, ProbeAnswer, Route, RouteProbe};
use agentd::direct::hooks::{DirectHook, Event, Hooks, TurnEnd, TurnVote};
use agentd::direct::slice::resumes_counted;
use agentd::events::{EventRecorder, TurnControls};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectOutcome,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn cancel_at(secs: u64) -> Arc<TurnControls> {
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(secs)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    controls
}

/// A failure the ladder retries, one it does not, and an error whose text speaks of a cancel: the text decides nothing.
fn errors() -> [(&'static str, Value); 3] {
    [
        (
            "Internal error: Service unavailable",
            json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
        ),
        (
            "Internal error: Malformed input request",
            json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
        ),
        ("Internal error: the request was cancelled", json!({})),
    ]
}

/// The cancel comes at 5 s and the engine ends the prompt with `answer` at 8 s, inside the grace. The run has `limit` seconds.
async fn cancelled_then(answer: Vec<Step>, limit: u64) -> Run {
    let controls = cancel_at(5);
    let mut p = plan(four());
    p.cancel = Some(controls.subscribe());
    p.timeout = Duration::from_secs(limit);
    let mut steps = vec![Step::Pause(8)];
    steps.extend(answer);
    let run = drive(Script::new(vec![steps, done("never")]), p, Some(controls)).await;
    assert!(
        run.end.raw.cancel_sent,
        "TRIGGER PRESENT: the cancel was written to the open prompt"
    );
    run
}

#[tokio::test(start_paused = true)]
async fn i1512_an_error_that_answers_the_users_cancel_is_the_users_stop() {
    for (message, data) in errors() {
        let run = cancelled_then(vec![Step::Fail(message, data)], 1000).await;
        let c = classify(&run.end.raw);
        assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{message}: {c:?}");
        assert_eq!(c.fault_hint, None, "no provider is at fault: {message}");
        let detail = c.detail.unwrap();
        assert!(
            detail.starts_with("the user's cancel came first") && detail.contains(message),
            "{detail}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn i1512_an_engine_that_dies_after_the_users_cancel_is_the_users_stop() {
    let run = cancelled_then(vec![Step::Close], 1000).await;
    let c = classify(&run.end.raw);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{c:?}");
    let detail = c.detail.unwrap();
    assert!(detail.contains("the engine closed its output"), "{detail}");
}

/// A stop reason that is no finished turn answers the cancel too, and so does a turn that ended without a message.
#[tokio::test(start_paused = true)]
async fn i1512_a_stop_reason_that_answers_the_users_cancel_is_the_users_stop() {
    for reason in ["refusal", "max_tokens", "end_turn", "made_up"] {
        let run = cancelled_then(vec![Step::Stop(reason)], 1000).await;
        let c = classify(&run.end.raw);
        assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{reason}: {c:?}");
        let detail = c.detail.unwrap();
        assert!(detail.contains(reason), "{detail}");
    }
}

/// The time limit ends the prompt inside the grace that the engine has to answer the cancel.
#[tokio::test(start_paused = true)]
async fn i1512_the_time_limit_after_the_users_cancel_is_the_users_stop() {
    let run = cancelled_then(vec![Step::Hang], 9).await;
    let c = classify(&run.end.raw);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{c:?}");
    let detail = c.detail.unwrap();
    assert!(detail.contains("time limit"), "{detail}");
}

/// The time limit came first: the engine reads nothing, so the driver's own `session/cancel` at the limit takes its 5 s, and the user
/// cancels in them.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_after_the_time_limit_is_not_the_users_stop() {
    let controls = cancel_at(11);
    let mut p = plan(four());
    p.cancel = Some(controls.subscribe());
    p.timeout = Duration::from_secs(9);
    let (client_w, engine_r) = tokio::io::duplex(16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        for result in [
            json!({"protocolVersion": 1}),
            json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": MODEL}]}),
        ] {
            let asked: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": result});
            out.write_all(format!("{answer}\n").as_bytes())
                .await
                .unwrap();
        }
        lines.next_line().await.unwrap();
        std::future::pending::<()>().await;
    });
    let activity = Activity::new();
    let mut client = AcpClient::new(client_r, client_w)
        .with_activity(activity.clone())
        .with_cancel(controls.subscribe(), Duration::from_secs(10));
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    assert!(
        *controls.subscribe().borrow(),
        "TRIGGER PRESENT: the user cancelled before the driver had written its own cancel"
    );
    assert_eq!(classify(&end.raw).outcome, DirectOutcome::StoppedTimeout);
}

/// What stays: the engine ended its turn with its message although the cancel had been written. Its work was done, and the run says that.
#[tokio::test(start_paused = true)]
async fn i1512_a_turn_that_ended_with_a_message_keeps_its_outcome() {
    let run = cancelled_then(done("All done."), 1000).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// What stays: nobody cancelled, so the engine's answers read as before.
#[tokio::test(start_paused = true)]
async fn i1512_without_a_cancel_the_same_answers_read_as_before() {
    for (step, outcome) in [
        (Step::Close, DirectOutcome::StoppedEngineDied),
        (Step::Stop("refusal"), DirectOutcome::StoppedRefusal),
        (Step::Stop("end_turn"), DirectOutcome::StoppedNoMessage),
    ] {
        let run = drive(Script::new(vec![vec![step]]), plan(four()), None).await;
        assert_eq!(classify(&run.end.raw).outcome, outcome);
    }
}

/// The engine ended its prompt by itself and the user cancelled the run after that: the engine's own stop came first.
#[tokio::test(start_paused = true)]
async fn i1512_the_engines_own_stop_before_the_cancel_names_the_cancel() {
    let (controls, _) = TurnControls::new();
    let mut p = plan(four());
    p.engine_stop_resumes = 0;
    p.cancel = Some(controls.subscribe());
    let late = Arc::new(CancelAtTurnEnd(controls.clone()));
    let run = drive_with(
        Script::new(vec![vec![Step::Cancelled]]),
        p,
        Some(controls),
        Hooks::new(vec![late]),
    )
    .await;
    assert!(
        !run.end.raw.cancel_sent,
        "TRIGGER PRESENT: nobody had cancelled"
    );
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert!(run.end.cancel_followed.is_some());
}

/// The engine refuses the session although the user has cancelled the run already: that cancel is the cause of the end too.
#[tokio::test(start_paused = true)]
async fn i1512_a_setup_the_engine_fails_after_the_users_cancel_is_the_users_stop() {
    for (up, outcome) in [
        (true, DirectOutcome::StoppedByUser),
        (false, DirectOutcome::StoppedSetupFailed),
    ] {
        let (controls, _) = TurnControls::new();
        if up {
            controls.deliver(&[PendingControl::Cancel]);
        }
        let mut p = plan(four());
        p.cancel = Some(controls.subscribe());
        // The scripted engine is on another model than the plan's: the model pin fails after `session/new`.
        p.model = "us.anthropic.claude-sonnet-5-5".into();
        let run = drive(Script::new(vec![]), p, Some(controls)).await;
        let c = classify(&run.end.raw);
        assert_eq!(c.outcome, outcome, "{c:?}");
        assert!(c.detail.unwrap().contains("model pin"));
    }
}

struct CancelAtTurnEnd(Arc<TurnControls>);

impl DirectHook for CancelAtTurnEnd {
    fn name(&self) -> &'static str {
        "i1512-cancel-at-turn-end"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        self.0.deliver(&[PendingControl::Cancel]);
        Box::pin(async { TurnVote::Done })
    }
}

/// The engine is gone when the user's cancel is written to it: the write fails, and the cancel still came first.
#[tokio::test]
async fn i1512_a_cancel_that_cannot_be_written_still_came_first() {
    let (client_w, engine_r) = tokio::io::duplex(1 << 12);
    let (_open, client_r) = tokio::io::duplex(1 << 12);
    let (up, signal) = tokio::sync::watch::channel(false);
    let activity = Activity::new();
    let mut client = AcpClient::new(client_r, client_w)
        .with_activity(activity.clone())
        .with_cancel(signal, Duration::from_secs(10));
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        lines.next_line().await.unwrap();
        drop(lines);
        up.send_replace(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let ended = client
        .request(
            "session/prompt",
            json!({"sessionId": "s-1"}),
            &mut collector,
        )
        .await;
    assert_eq!(
        ended,
        Err(AcpError::Closed),
        "TRIGGER PRESENT: the write failed"
    );
    assert!(activity.cancel_came_first());
}

/// A module that says after the first answer that the engine works on by itself.
struct WorksOn;

impl DirectHook for WorksOn {
    fn name(&self) -> &'static str {
        "i1512-works-on"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        Box::pin(async {
            TurnVote::Wait {
                until: Duration::from_secs(60),
            }
        })
    }
}

/// The run is held for an engine at work. The cancel is raised and then the engine's pipe closes, both before the driver looks: the cancel
/// came first. The driver picks one of two ready things at random, so the order is tried often.
#[tokio::test(start_paused = true)]
async fn i1512_a_pipe_that_closes_after_the_cancel_in_a_hold_is_the_users_stop() {
    for _ in 0..40 {
        let (controls, _) = TurnControls::new();
        let (client_w, engine_r) = tokio::io::duplex(1 << 16);
        let (mut out, client_r) = tokio::io::duplex(1 << 16);
        let c = controls.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(engine_r).lines();
            for result in [
                json!({"protocolVersion": 1}),
                json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": MODEL}]}),
                json!({"stopReason": "end_turn"}),
            ] {
                let asked: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": result});
                out.write_all(format!("{answer}\n").as_bytes())
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            c.deliver(&[PendingControl::Cancel]);
            drop(out);
            while let Ok(Some(_)) = lines.next_line().await {}
        });
        let activity = Activity::new();
        let mut p = plan(four());
        p.cancel = Some(controls.subscribe());
        let mut client = AcpClient::new(client_r, client_w)
            .with_activity(activity.clone())
            .with_cancel(controls.subscribe(), Duration::from_secs(10));
        let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"))
            .with_hooks(Hooks::new(vec![Arc::new(WorksOn)]));
        let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
        assert_eq!(classify(&end.raw).outcome, DirectOutcome::StoppedByUser);
    }
}

/// Cancels the run after its last stage has ended and before the run is over.
struct CancelAtTheEnd(Arc<TurnControls>);

impl DirectHook for CancelAtTheEnd {
    fn name(&self) -> &'static str {
        "i1517-cancel-at-the-end"
    }

    fn on_event(&self, event: &Event<'_>) {
        if matches!(event, Event::SessionEnded(_)) {
            self.0.deliver(&[PendingControl::Cancel]);
        }
    }
}

/// Issue 1517, what stays: a cancel that follows a failed setup (here a session on another model than the run's) or the time limit is not named
/// in the detail; one that follows a provider's error is.
#[tokio::test(start_paused = true)]
async fn i1517_a_cancel_after_a_failed_setup_or_the_time_limit_is_not_named() {
    let refused = Step::Fail(
        "Internal error: You don't have access to the model with the specified model ID.",
        json!({"errorName": "AccessDeniedException", "isRetryable": false, "statusCode": 403}),
    );
    for (model, step, outcome, named) in [
        (
            "us.anthropic.claude-sonnet-5-5",
            Step::Hang,
            DirectOutcome::StoppedSetupFailed,
            false,
        ),
        (MODEL, Step::Hang, DirectOutcome::StoppedTimeout, false),
        (MODEL, refused, DirectOutcome::StoppedProviderError, true),
    ] {
        let (controls, _) = TurnControls::new();
        let mut p = plan(four());
        p.cancel = Some(controls.subscribe());
        p.model = model.into();
        p.failover = None;
        p.timeout = Duration::from_secs(100);
        let hooks = Hooks::new(vec![Arc::new(CancelAtTheEnd(controls.clone()))]);
        let run = drive_with(Script::new(vec![vec![step]]), p, None, hooks).await;
        assert!(
            *controls.subscribe().borrow(),
            "TRIGGER PRESENT: the user cancelled before the run was over"
        );
        assert_eq!(classify(&run.end.raw).outcome, outcome);
        assert_eq!(run.end.cancel_followed.is_some(), named, "{outcome:?}");
    }
}

/// A small test request that is never answered.
#[derive(Debug)]
struct NoAnswer;

impl RouteProbe for NoAnswer {
    fn probe<'a>(&'a self, _route: &'a Route) -> agentd::BoxFuture<'a, ProbeAnswer> {
        Box::pin(std::future::pending())
    }
}

/// The time limit comes while the ladder asks the next route: that is between two tries too. An end that is no time limit leaves no such
/// words.
#[tokio::test(start_paused = true)]
async fn i1512_a_time_limit_before_a_switch_came_between_two_tries() {
    let [(message, data), ..] = errors();
    let fails = |n| vec![vec![Step::Fail(message, data.clone())]; n];
    let mut p = plan(four());
    p.timeout = Duration::from_secs(100);
    p.failover = Some(FailoverPlan::new(four()).with_probe(Arc::new(NoAnswer)));
    let run = drive(Script::new(fails(9)), p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    assert!(
        run.end.waiting.is_some_and(|w| w.contains(message)),
        "the words of the failure before the switch"
    );
    let mut p = plan(four());
    p.failover = None;
    let run = drive(Script::new(fails(9)), p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedProviderError
    );
    assert_eq!(run.end.waiting, None);
}

// ---- what the stored tries count to ------------------------------------------------------------------------------------------------------

const MODEL: &str = "us.anthropic.claude-opus-5-5";

fn tried(kind: DirectAttemptKind, wait: Option<u64>, model: Option<&str>) -> DirectAttempt {
    DirectAttempt {
        n: 1,
        kind,
        started_at: "2026-12-24T00:00:00Z".into(),
        ended_at: "2026-12-24T00:00:01Z".into(),
        result: DirectAttemptResult::ProviderError,
        retry_class: Some("transient".into()),
        detail: None,
        backoff_s: wait,
        model_id: model.map(str::to_string),
    }
}

#[test]
fn i1512_the_stored_tries_count_the_resumes_of_the_last_chain_alone() {
    use DirectAttemptKind::{Instruction, Prompt, Resume};
    let failed = |kind, wait| tried(kind, wait, None);
    let answered = DirectAttempt {
        result: DirectAttemptResult::Ok,
        ..failed(Resume, None)
    };
    let silent = DirectAttempt {
        retry_class: Some("silence".into()),
        ..failed(Resume, None)
    };
    let own_stop = DirectAttempt {
        result: DirectAttemptResult::EngineCancelled,
        ..failed(Resume, Some(5))
    };
    let on = |m| tried(Resume, Some(5), Some(m));
    let cases = [
        (vec![], None),
        (vec![failed(Prompt, None)], None),
        (
            vec![failed(Prompt, Some(5)), failed(Resume, Some(10))],
            Some(2),
        ),
        // A message's prompt in the place of the resume goes on with the chain; a stage that ended begins a new one.
        (
            vec![failed(Prompt, Some(5)), failed(Instruction, Some(10))],
            Some(2),
        ),
        (
            vec![failed(Resume, None), failed(Instruction, Some(10))],
            Some(1),
        ),
        // A try the model answered and a silence end the count; the engine's own stop is no resume of the route.
        (
            vec![failed(Prompt, Some(5)), answered, failed(Resume, Some(5))],
            Some(1),
        ),
        (
            vec![failed(Prompt, Some(5)), silent, failed(Resume, Some(5))],
            Some(1),
        ),
        (
            vec![failed(Prompt, Some(5)), own_stop, failed(Resume, Some(5))],
            Some(2),
        ),
        // Only the run's own model, and only its last stretch.
        (vec![on(MODEL), on("b")], Some(1)),
        (vec![on(MODEL), on("b"), on(MODEL)], Some(1)),
        (vec![on("b"), on("b")], None),
    ];
    for (tries, spent) in cases {
        assert_eq!(resumes_counted(&tries, MODEL), spent, "{tries:?}");
    }
}
