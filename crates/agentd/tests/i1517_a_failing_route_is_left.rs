//! Issue 1517: a route that works well is kept, and one that keeps failing is left for another one. While another route is usable the ladder keeps the
//! resumes this route took, and short work does not give them back: at the number of the failure (`RetryPolicy::allowed`, the idle limit's own smaller
//! one, a fallback's one) the run goes on elsewhere. Work as long as the longest wait sets that count to 0. A run with no other route, and one whose
//! other routes are all out for the session, keep the rule of issue 1512. The scripted engine and the paused clock of `direct_failover.rs`.
//! Two whole sessions: `i1512_chain_to_the_next_session.rs`.
#![allow(clippy::unwrap_used)]

use crate::b776_summary_fit::summary;
use crate::common;
use crate::direct_failover::{
    OPUS_GLOBAL, OPUS_US, Run, Script, Step, completed_call, done, drive, events_of, four,
    models_by_prompt, plan, say, set_calls, texts,
};
use crate::i1512_chain_to_the_next_session::second_session;

use agentd::acp::AcpError;
use agentd::direct::classify::{Classified, classify, with_waiting};
use agentd::direct::failover::{FailoverPlan, FailoverRecord, Ladder, LadderPolicy, Next};
use agentd::direct::retry::{RetryClass, RetryPolicy};
use agentd::direct::slice::{Spent, chain_left};
use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectOutcome, DirectSwitchKind,
};
use serde_json::json;
use std::time::{Duration, Instant};

/// One tool call completes, and then the provider fails.
fn works_then_fails() -> Vec<Step> {
    let mut v = completed_call("w1", "make test");
    v.extend([
        Step::Pause(60),
        Step::Fail(
            "Internal error: Service unavailable",
            json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
        ),
    ]);
    v
}

fn ladder(routes: usize) -> Ladder {
    Ladder::new(
        four()[..routes].to_vec(),
        LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5))),
    )
}

fn down() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: Service unavailable".into(),
        data: None,
    }
}

fn idle() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: The operation timed out.".into(),
        data: None,
    }
}

/// Cline sent the request six times itself.
fn spent() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: Service unavailable".into(),
        data: Some(json!({"statusCode": 503, "isRetryable": true, "attempts": 6})),
    }
}

/// The model worked and then the try failed with `err`.
fn worked_then(l: &mut Ladder, err: &AcpError) -> Next {
    l.answered();
    l.failed(RetryClass::Transient, err, Instant::now())
}

#[tokio::test(start_paused = true)]
async fn i1517_a_route_that_fails_after_each_call_is_left_after_its_three_resumes() {
    let mut script = vec![works_then_fails(); 4];
    script.push(done("All done."));
    let run = drive(Script::new(script), plan(four()), None).await;
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL]
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    // The person sees the count that decides.
    let tries: Vec<_> = events_of(&run, "provider-retry")
        .iter()
        .map(|e| (e["attempt"].as_u64(), e["of"].as_u64()))
        .collect();
    assert_eq!(
        tries,
        [2, 3, 4].map(|n| (Some(n), Some(4))),
        "try n of 4, over the work"
    );
}

/// The model works for `secs` seconds, a tool call completes every ten minutes and at the end, and then the provider fails with `fail`.
fn works_for(secs: u64, fail: Step) -> Vec<Step> {
    let mut v = Vec::new();
    let mut left = secs;
    while left > 0 {
        let piece = left.min(600);
        v.push(Step::Pause(piece));
        v.extend(completed_call("w1", "make test"));
        left -= piece;
    }
    v.push(fail);
    v
}

fn unavailable() -> Step {
    works_then_fails().pop().unwrap()
}

fn timed_out() -> Step {
    Step::Fail("Internal error: The operation timed out.", json!({}))
}

/// The models of the prompts of a run over `script` that ends with an answer.
async fn models_of(mut script: Vec<Vec<Step>>) -> Vec<String> {
    let prompts = script.len() + 1;
    script.push(done("All done."));
    let run = drive(Script::new(script), plan(four()), None).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    let models = models_by_prompt(&run);
    assert_eq!(models.len(), prompts);
    models
}

/// `n` prompts on the model the person chose, then `m` on its other profile.
fn stays_then_moves(n: usize, m: usize) -> Vec<&'static str> {
    [vec![OPUS_US; n], vec![OPUS_GLOBAL; m]].concat()
}

/// The provider fails once an hour, and the model works well between the errors: the run keeps the model the person chose.
#[tokio::test(start_paused = true)]
async fn i1517_errors_an_hour_apart_keep_the_route() {
    let models = models_of(vec![works_for(3_600, unavailable()); 6]).await;
    assert_eq!(models, stays_then_moves(7, 0));
}

/// Long work sets the count to 0. The error that ended it is the first of the new count, so the fourth error from it on moves the run.
#[tokio::test(start_paused = true)]
async fn i1517_quick_errors_after_long_work_count_from_zero() {
    let mut script = vec![works_then_fails(); 3];
    script.push(works_for(3_600, unavailable()));
    script.extend(vec![works_then_fails(); 3]);
    assert_eq!(models_of(script).await, stays_then_moves(7, 1));
}

/// "Long" is the longest wait of the ladder, 300 s: a try of a second less gives nothing back.
#[tokio::test(start_paused = true)]
async fn i1517_long_work_is_as_long_as_the_longest_wait() {
    for (secs, stays) in [(299, 4), (300, 5)] {
        let models = models_of(vec![works_for(secs, unavailable()); 4]).await;
        assert_eq!(models, stays_then_moves(stays, 5 - stays), "{secs} s");
    }
}

/// A fallback that works well is kept the same way, on its one resume.
#[tokio::test(start_paused = true)]
async fn i1517_a_fallback_that_works_for_long_is_kept() {
    let mut script = vec![works_then_fails(); 4];
    script.extend(vec![works_for(3_600, unavailable()); 4]);
    assert_eq!(models_of(script).await, stays_then_moves(4, 5));
}

/// What stays: long work that the engine's idle limit ends gives nothing back (issue 1139), and neither does a long try with words alone.
#[tokio::test(start_paused = true)]
async fn i1517_a_long_try_that_shows_no_healthy_route_gives_nothing_back() {
    let models = models_of(vec![works_for(3_600, timed_out()); 2]).await;
    assert_eq!(models, stays_then_moves(2, 1), "idle timeouts");
    let words = vec![say("Let me look."), Step::Pause(700), unavailable()];
    let models = models_of(vec![words; 4]).await;
    assert_eq!(models, stays_then_moves(4, 1), "words alone");
}

/// The session before spent the resumes of the run's model. The first prompt of this one runs on another model, which a message asked for (the plan
/// the driver makes then): that route spent none, so it has its own, with work before the failure and without.
#[tokio::test(start_paused = true)]
async fn i1517_the_carried_count_is_of_the_runs_model_alone() {
    for first in [works_then_fails(), works_then_fails().split_off(2)] {
        stays_on_the_asked_model(first).await;
    }
}

async fn stays_on_the_asked_model(first: Vec<Step>) {
    let mut p = plan(four());
    p.retry = p.retry.with_spent(Spent {
        since_answer: 3,
        on_route: 3,
        idle: 0,
    });
    p.failover = p.failover.map(|f| {
        f.preferring(Some(OPUS_GLOBAL))
            .starting_on(Some(OPUS_GLOBAL))
    });
    let script = Script::new(vec![first, done("All done.")]);
    let run = drive(script, p, None).await;
    assert_eq!(texts(&run).len(), 2);
    assert!(
        set_calls(&run).is_empty(),
        "the run stays on the route: {:?}",
        set_calls(&run)
    );
}

/// What stays: a run with one route has nowhere to go, and the work gives the retries back each time.
#[tokio::test(start_paused = true)]
async fn i1517_a_run_with_one_route_goes_on_as_long_as_it_works() {
    let mut script = vec![works_then_fails(); 9];
    script.push(done("All done."));
    let mut p = plan(four());
    p.failover = None;
    let run = drive(Script::new(script), p, None).await;
    assert_eq!(texts(&run).len(), 10);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// A fallback has its one resume, over its work too.
#[test]
fn i1517_a_fallback_that_fails_after_work_is_left_after_its_one_resume() {
    let mut l = ladder(4);
    l.switched(1);
    assert!(matches!(worked_then(&mut l, &down()), Next::Retry { .. }));
    assert_eq!(
        worked_then(&mut l, &down()),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

/// The two counts are apart: the resume another failure took before the work is not the one of the idle limit, whose number is one.
#[test]
fn i1517_an_error_before_the_work_leaves_the_resume_after_an_idle_timeout() {
    let mut l = ladder(4);
    assert!(matches!(worked_then(&mut l, &down()), Next::Retry { .. }));
    assert!(matches!(worked_then(&mut l, &idle()), Next::Retry { .. }));
    assert_eq!(l.retry_progress(), (1, 1), "try 2 of 2");
    assert!(matches!(
        worked_then(&mut l, &idle()),
        Next::Switch { to: 1, .. }
    ));
}

/// The other way round: an idle timeout before the work takes none of the three resumes of another failure.
#[test]
fn i1517_an_idle_timeout_before_the_work_leaves_the_three_resumes_of_other_failures() {
    let mut l = ladder(4);
    assert!(matches!(worked_then(&mut l, &idle()), Next::Retry { .. }));
    for n in 1..=3 {
        assert!(
            matches!(worked_then(&mut l, &down()), Next::Retry { .. }),
            "failure {n}"
        );
        assert_eq!(l.retry_progress(), (n, 3));
    }
    assert!(matches!(
        worked_then(&mut l, &down()),
        Next::Switch { to: 1, .. }
    ));
}

/// With every other route out for the session the run is as one with a single route: work gives the retries back, after an idle timeout too.
#[test]
fn i1517_with_no_other_usable_route_work_gives_the_retries_back() {
    for err in [down(), idle()] {
        let mut l = ladder(2);
        l.exclude(1);
        for n in 1..=9 {
            assert!(
                matches!(worked_then(&mut l, &err), Next::Retry { .. }),
                "failure {n}: {err:?}"
            );
        }
    }
}

/// The run over `script` with the two profiles of the chosen model as its only routes, and `limit_s` seconds of time.
async fn on_two_routes(script: Vec<Vec<Step>>, limit_s: u64) -> Run {
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()[..2].to_vec()));
    p.timeout = Duration::from_secs(limit_s);
    drive(Script::new(script), p, None).await
}

/// The chosen model fails and the run moves on. The other route works for two hours before it gives an error, and the run comes back. The chosen model
/// then completes a call in each try and fails again and again: the run waits, begins a new pass and gets back to the route that worked.
/// `chosen` and `other` are the tries that each route gets for the failure `fail`.
async fn gets_back(fail: Step, chosen: usize, other: usize) {
    let short = || works_for(60, fail.clone());
    let mut script = vec![short(); chosen];
    script.push(works_for(7_200, fail.clone()));
    script.extend(vec![short(); other - 1 + 2 * chosen]);
    script.push(done("All done."));
    let run = on_two_routes(script, 27_900).await;
    let expected = [
        vec![OPUS_US; chosen],
        vec![OPUS_GLOBAL; other],
        vec![OPUS_US; 2 * chosen],
        vec![OPUS_GLOBAL],
    ]
    .concat();
    assert_eq!(models_by_prompt(&run), expected, "{fail:?}");
    assert_eq!(events_of(&run, "provider-wait").len(), 1, "{fail:?}");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// Cline sent the request six times itself: each route gets one try.
#[tokio::test(start_paused = true)]
async fn i1517_errors_sent_again_lead_back_to_the_route_that_worked() {
    let sent_again = json!({"isRetryable": true, "statusCode": 503, "attempts": 6});
    gets_back(
        Step::Fail("Internal error: Service unavailable", sent_again),
        1,
        1,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn i1517_errors_lead_back_to_the_route_that_worked() {
    gets_back(unavailable(), 4, 2).await;
}

#[tokio::test(start_paused = true)]
async fn i1517_idle_timeouts_lead_back_to_the_route_that_worked() {
    gets_back(timed_out(), 2, 2).await;
}

/// Each try on either route completes a call and then fails. The run goes round the two, with the first wait of the schedule between the rounds, until
/// its time limit. The other route's two tries take the two minutes after which the chosen model has its new try, so that one runs twice in a round.
#[tokio::test(start_paused = true)]
async fn i1517_two_routes_that_both_fail_after_work_take_turns_until_the_time_limit() {
    let run = on_two_routes(vec![works_then_fails(); 200], 7_200).await;
    let end = classify(&run.end.raw);
    assert_eq!(end.outcome, DirectOutcome::StoppedTimeout);
    let models = models_by_prompt(&run);
    let round = [vec![OPUS_US; 4], vec![OPUS_GLOBAL; 2], vec![OPUS_US; 4]].concat();
    let expected: Vec<_> = round.into_iter().cycle().take(models.len()).collect();
    assert_eq!(models, expected);
    let waits: Vec<_> = events_of(&run, "provider-wait")
        .iter()
        .map(|e| e["waitS"].as_u64())
        .collect();
    assert!(waits.len() >= 9, "{waits:?}");
    assert_eq!(waits, vec![Some(30); waits.len()]);
}

/// Both routes worked before they failed, and then no try shows work any more: the waits add up and the outage notice tells the person, once. A
/// try that completes a call ends the outage (issue 1512) and starts that sum anew.
#[tokio::test(start_paused = true)]
async fn i1517_two_routes_that_fail_after_work_raise_the_outage_notice() {
    let mut script = vec![works_then_fails(); 6];
    script.extend(vec![vec![unavailable()]; 200]);
    let run = on_two_routes(script, 7_200).await;
    let end = classify(&run.end.raw);
    assert_eq!(end.outcome, DirectOutcome::StoppedTimeout);
    let notices = events_of(&run, "needs-input");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["reason"], "provider_outage");
    assert_eq!(notices[0]["blocking"], false);
}

/// What stays (issue 1512): while each try completes a call no notice comes, though the waits together are longer than the notice's limit.
#[tokio::test(start_paused = true)]
async fn i1517_no_outage_notice_comes_while_two_routes_take_turns_and_work() {
    // `events_of` empties the recorder, so each kind of event has a run of its own.
    let mut counts = Vec::new();
    for kind in ["provider-wait", "needs-input"] {
        let mut routes = FailoverPlan::new(four()[..2].to_vec());
        routes.notice_after = Duration::from_secs(60);
        let mut p = plan(four());
        p.failover = Some(routes);
        p.timeout = Duration::from_secs(7_200);
        let run = drive(Script::new(vec![works_then_fails(); 200]), p, None).await;
        counts.push(events_of(&run, kind).len());
    }
    assert!(counts[0] > 2, "waits of 30 s each: {counts:?}");
    assert_eq!(counts[1], 0, "{counts:?}");
}

/// The last route left does not answer its small test request: the run waits for a new pass, also beside a route that works.
#[test]
fn i1517_a_last_route_that_does_not_answer_its_test_request_leads_to_the_wait() {
    for err in [down(), spent()] {
        let mut l = ladder(2);
        let next = (0..4)
            .map(|_| worked_then(&mut l, &err))
            .find(|n| !matches!(n, Next::Retry { .. }));
        assert!(matches!(next, Some(Next::Switch { to: 1, .. })), "{next:?}");
        let next = l.unanswered(1, Instant::now());
        assert!(matches!(next, Next::AllDown { .. }), "{next:?}");
    }
}

/// What stays: an error that Cline had sent several times itself gets no resume on the last route of the pass, whether
/// the route before it worked or not.
#[test]
fn i1517_a_spent_error_on_the_last_route_of_an_outage_gets_no_resume() {
    for worked_before in [false, true] {
        let mut l = ladder(2);
        if worked_before {
            l.answered();
        }
        let fails = |l: &mut Ladder| l.failed(RetryClass::Transient, &spent(), Instant::now());
        assert!(matches!(fails(&mut l), Next::Switch { to: 1, .. }));
        l.switched(1);
        assert!(
            matches!(fails(&mut l), Next::AllDown { .. }),
            "worked before: {worked_before}"
        );
    }
}

/// A fallback has its one resume. Once that is spent, the next failure takes the run back to the model the person chose, when that one failed two
/// minutes ago or earlier.
#[test]
fn i1517_a_fallback_with_no_try_left_goes_back_to_the_chosen_model() {
    let mut l = ladder(2);
    let t = Instant::now();
    for _ in 1..=4 {
        let _ = l.failed(RetryClass::Transient, &down(), t);
    }
    l.switched(1);
    let mut fails_at = |s: u64| {
        l.answered();
        l.failed(RetryClass::Transient, &down(), t + Duration::from_secs(s))
    };
    assert!(matches!(fails_at(10), Next::Retry { .. }));
    assert!(matches!(fails_at(130), Next::Switch { to: 0, .. }));
}

/// The count is of the route: the next one starts with its own, and so does each route in a new pass.
#[test]
fn i1517_a_move_and_a_new_pass_start_the_count_anew() {
    let mut l = ladder(3);
    let resumes = |l: &mut Ladder| {
        (0..9)
            .take_while(|_| matches!(worked_then(l, &down()), Next::Retry { .. }))
            .count()
    };
    assert_eq!(resumes(&mut l), 3);
    assert_eq!(l.begin_pass(0, Instant::now()), None);
    assert_eq!(resumes(&mut l), 3);
    l.switched(1);
    assert_eq!(resumes(&mut l), 1);
}

// ---- the next session ------------------------------------------------------------------------------------------------------------------

/// The seconds a prompt works.
fn length(prompt: &[Step]) -> u64 {
    prompt
        .iter()
        .map(|s| if let Step::Pause(n) = s { *n } else { 0 })
        .sum()
}

/// The models of the prompts of session 2 over `second`. Session 1 ran over `first`, moved `switches` times and met its time limit in the wait after
/// its last failure; session 2 reads the tries that session 1 stores in its summary.
async fn models_after(
    first: Vec<Vec<Step>>,
    switches: usize,
    mut second: Vec<Vec<Step>>,
) -> Vec<String> {
    const WAIT_S: u64 = 600;
    let waits = u64::try_from(first.len() - 1 - switches).unwrap();
    let worked: u64 = first.iter().map(|p| length(p)).sum();
    let mut p = plan(four());
    p.retry = RetryPolicy::new(3, Duration::from_secs(WAIT_S));
    p.timeout = Duration::from_secs(worked + waits * WAIT_S + WAIT_S / 2);
    let tries = first.len();
    let run = drive(Script::new(first), p, None).await;
    assert_eq!(texts(&run).len(), tries);
    let end = with_waiting(classify(&run.end.raw), run.end.waiting.as_deref());
    let mut s = summary(0, 0, None);
    s.outcome = end.outcome;
    s.detail = end.detail;
    s.attempts = run.end.attempts.clone();
    s.failover = run.end.failover.clone();
    let file = common::scratch("i1517").join("summary.json");
    std::fs::write(&file, serde_json::to_vec(&s).unwrap()).unwrap();
    let left = chain_left(&file, &second_session(), OPUS_US);
    let spent = left.expect("TRIGGER PRESENT: the session ended between two tries");
    let mut p = plan(four());
    p.retry = p.retry.with_spent(spent.unwrap_or_default());
    second.push(done("All done."));
    models_by_prompt(&drive(Script::new(second), p, None).await)
}

/// Two quick errors, long work, two errors: within a session the long work sets the count to 0 and two of the three resumes are gone. The next
/// session counts the same two.
#[tokio::test(start_paused = true)]
async fn i1517_long_work_gives_the_count_back_over_a_hand_over() {
    let mut first = vec![works_then_fails(); 2];
    first.push(works_for(3_600, unavailable()));
    first.push(works_then_fails());
    let models = models_after(first, 0, vec![works_then_fails(); 2]).await;
    assert_eq!(models, stays_then_moves(2, 1));
    // Long work that ends the session's last try: its own error is the one that counts.
    let mut first = vec![works_then_fails(); 2];
    first.push(works_for(3_600, unavailable()));
    let models = models_after(first, 0, vec![works_then_fails(); 3]).await;
    assert_eq!(models, stays_then_moves(3, 1));
    // What stays: without long work each of them counts.
    let models = models_after(vec![works_then_fails(); 3], 0, vec![works_then_fails()]).await;
    assert_eq!(models, stays_then_moves(1, 1));
}

/// The two counts are apart in the next session too: session 1 spent one resume of each, so an idle timeout moves the run at once, and the other
/// failures have two left. (A session that made one try lists none.)
#[tokio::test(start_paused = true)]
async fn i1517_the_idle_count_goes_over_apart() {
    let idle = || works_for(60, timed_out());
    let one_of_each = || vec![works_then_fails(), idle()];
    let models = models_after(one_of_each(), 0, vec![works_then_fails(); 3]).await;
    assert_eq!(models, stays_then_moves(3, 1));
    let models = models_after(one_of_each(), 0, vec![idle()]).await;
    assert_eq!(models, stays_then_moves(1, 1));
    let models = models_after(vec![works_then_fails(); 2], 0, vec![idle(), idle()]).await;
    assert_eq!(models, stays_then_moves(2, 1));
}

/// Session 1 had left the chosen model without an answer there or after it. Session 2 leaves it at the next such failure, and work there gives it its
/// resumes, as when a run comes back to the model within a session.
#[tokio::test(start_paused = true)]
async fn i1517_a_model_the_session_before_left_without_an_answer_needs_work_first() {
    let first = || vec![vec![unavailable()]; 5];
    let models = models_after(first(), 1, vec![vec![unavailable()]]).await;
    assert_eq!(models, stays_then_moves(1, 1));
    let models = models_after(first(), 1, vec![works_then_fails(); 4]).await;
    assert_eq!(models, stays_then_moves(4, 1));
}

/// A failed resume on the chosen model as a session of a run with more than one route stores it.
fn stored(class: &str) -> DirectAttempt {
    DirectAttempt {
        n: 1,
        kind: DirectAttemptKind::Resume,
        started_at: "2026-10-13T18:00:00Z".into(),
        ended_at: "2026-10-13T18:00:01Z".into(),
        result: DirectAttemptResult::ProviderError,
        retry_class: Some(class.into()),
        detail: None,
        backoff_s: Some(5),
        model_id: Some(OPUS_US.into()),
    }
}

/// What the next session reads of a session that ended between two tries with `attempts`.
fn left_by(attempts: Vec<DirectAttempt>) -> Option<Spent> {
    let mut s = summary(0, 0, None);
    let end = with_waiting(
        Classified {
            outcome: DirectOutcome::StoppedTimeout,
            turn_outcome: s.turn_outcome,
            detail: None,
            fault_hint: None,
        },
        Some("the provider failed"),
    );
    s.outcome = end.outcome;
    s.detail = end.detail;
    s.attempts = attempts;
    s.failover = Some(FailoverRecord::default().note(&FailoverPlan::new(four())));
    let file = common::scratch("i1517").join("summary.json");
    std::fs::write(&file, serde_json::to_vec(&s).unwrap()).unwrap();
    chain_left(&file, &second_session(), OPUS_US).unwrap()
}

/// The engine ended the prompt itself, and the route did not answer the question that followed: the ladder counted a provider failure, so the next
/// session counts it too. A stop that stays the engine's own is none.
#[test]
fn i1517_a_stop_that_was_a_provider_failure_counts_in_the_next_session() {
    for (class, on_route) in [("transient", Some(2)), ("engine_stop", None)] {
        let stop = DirectAttempt {
            result: DirectAttemptResult::EngineCancelled,
            ..stored(class)
        };
        let left = left_by(vec![stop; 2]);
        assert_eq!(left.map(|s| s.on_route), on_route, "{class}");
    }
}

/// A message cut the second try and the engine did not answer the cancel. The engine lives and the chain goes on, within a session and over a
/// hand-over, so both failures count. An engine that died is stored with the same class and ends the count.
#[test]
fn i1517_a_cancel_with_no_answer_does_not_end_the_count_of_the_next_session() {
    for (detail, count) in [
        ("the prompt was cancelled before the model answered", 2),
        ("the engine closed its output", 1),
    ] {
        let cut = DirectAttempt {
            detail: Some(detail.into()),
            backoff_s: None,
            ..stored("never")
        };
        let left = left_by(vec![stored("transient"), cut, stored("transient")]).unwrap();
        assert_eq!(
            (left.since_answer, left.on_route),
            (count, count),
            "{detail}"
        );
    }
}
