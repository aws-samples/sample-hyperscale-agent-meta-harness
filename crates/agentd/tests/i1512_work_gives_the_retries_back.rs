//! Issue 1512: work of the model gives the retries back and closes the notice of an outage, during a prompt as after it, by one rule for a first and a
//! later session (`retry::model_answered`). A `now` message that the engine acknowledges as the session's time ends leaves the run to the next
//! session, and a cancel that comes while the ladder asks or switches routes names the failure before it. The scripted engine and the paused
//! clock of `direct_failover.rs`; the module `Cuts` interrupts a prompt as the message module does. The table in
//! `crates/agentd/src/direct/AGENTS.md` names the test of each row.
#![allow(clippy::unwrap_used)]

use crate::direct_failover::{
    OPUS_GLOBAL, OPUS_US, Prompts, Script, Setting, Step, completed_call, done, drive, drive_with,
    engine, four, loop_guard_stop, models_by_prompt, plan, say, set_calls, texts,
};

use agentd::acp::{Activity, Interrupt};
use agentd::direct::classify::{Classified, classify, with_cancel_followed, with_waiting};
use agentd::direct::collector::DirectCollector;
use agentd::direct::disk::{DiskCheck, DiskProbe, Limits, Reading};
use agentd::direct::driver::{
    AuditSink, DriverEnd, NoProbe, PromptPlan, Respawn, RespawnFuture, run_direct_stages,
};
use agentd::direct::failover::{
    FailoverPlan, FailoverRecord, ProbeAnswer, Route, RouteProbe, SessionEffort,
};
use agentd::direct::hooks::{DirectHook, Event, Hooks, ResumeAsk, TurnEnd, TurnVote, Wire};
use agentd::direct::retry::{RetryPolicy, prompt_with_retry};
use agentd::direct::slice::{Spent, resumes_counted};
use agentd::events::{EventRecorder, TurnControls};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{DirectAttemptResult, DirectOutcome};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::DuplexStream;

const MESSAGE: &str = "Use the second fixture";

fn down() -> Step {
    Step::Fail(
        "Internal error: Service unavailable",
        json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
    )
}

fn fails() -> Vec<Step> {
    vec![down()]
}

/// The model works for twenty minutes, one tool call completes, and then the provider fails once.
fn works_then_fails() -> Vec<Step> {
    let mut v = vec![Step::Pause(600)];
    v.extend(completed_call("w1", "make test"));
    v.extend([Step::Pause(600), down()]);
    v
}

/// `n` prompts that fail at once.
fn failing(n: usize) -> Vec<Vec<Step>> {
    vec![fails(); n]
}

/// A plan with one route and `resumes` tries after the first, `used` of them spent by the session before.
fn one_route(resumes: u32, used: u32) -> PromptPlan {
    let mut p = plan(four());
    p.failover = None;
    p.retry = RetryPolicy::new(resumes, Duration::from_secs(5)).with_spent(Spent {
        since_answer: used,
        on_route: used,
        idle: 0,
    });
    p
}

/// Interrupts prompt `cut` after `at` seconds, as the message module does for a `now` message, takes `votes_after` seconds at the turn end and then
/// sends the message.
struct Cuts {
    interrupt: Interrupt,
    cut: u32,
    at: u64,
    votes_after: u64,
    /// The interrupt is for a message; a brake of the goal loop sends none.
    for_a_message: bool,
}

impl DirectHook for Cuts {
    fn name(&self) -> &'static str {
        "i1512-cuts"
    }

    fn on_event(&self, event: &Event<'_>) {
        if matches!(event, Event::PromptSent(p) if p.no == self.cut) {
            let (interrupt, at) = (self.interrupt.clone(), self.at);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(at)).await;
                assert!(
                    interrupt.interrupt(),
                    "TRIGGER PRESENT: the prompt was open"
                );
            });
        }
    }

    fn interrupted_to_send(&self) -> bool {
        self.for_a_message
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if !end.interrupted {
                return TurnVote::Done;
            }
            tokio::time::sleep(Duration::from_secs(self.votes_after)).await;
            TurnVote::Prompt(MESSAGE.to_string())
        })
    }
}

struct CutRun {
    end: DriverEnd,
    prompts: Prompts,
    rec: Arc<EventRecorder>,
    /// The stop digests by file name; a later one of the same name replaces it.
    digests: BTreeMap<String, Value>,
}

#[derive(Default)]
struct Digests(Mutex<BTreeMap<String, Value>>);

impl AuditSink for Digests {
    fn put<'a>(
        &'a self,
        file: &'a str,
        bytes: Vec<u8>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        let digest = serde_json::from_slice(&bytes).unwrap();
        self.0.lock().unwrap().insert(file.to_string(), digest);
        Box::pin(async { Ok(()) })
    }
}

/// A host that cannot restart its engine and keeps the stop digests.
struct Audited(Arc<Digests>);

impl Respawn for Audited {
    type R = DuplexStream;
    type W = DuplexStream;

    fn respawn(&mut self) -> RespawnFuture<'_, DuplexStream, DuplexStream> {
        Box::pin(async { Err("this run cannot restart its engine".to_string()) })
    }

    fn audit(&self) -> Option<Arc<dyn AuditSink>> {
        Some(self.0.clone())
    }
}

impl CutRun {
    fn prompts(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }

    /// The kinds of the progress events, in order.
    fn kinds(&self) -> Vec<String> {
        self.rec
            .drain()
            .into_iter()
            .filter_map(|e| match e.payload {
                harness_protocol::envelope::Payload::Inline { value } => {
                    value["kind"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect()
    }
}

/// A run whose prompt `cut` is interrupted 2 s after it went out.
async fn cut_run(script: Vec<Vec<Step>>, p: PromptPlan, cut: u32) -> CutRun {
    cut_run_at(script, p, cut, 2, 0).await
}

async fn cut_run_at(
    script: Vec<Vec<Step>>,
    p: PromptPlan,
    cut: u32,
    at: u64,
    votes_after: u64,
) -> CutRun {
    cut_run_for(script, p, cut, at, votes_after, true).await
}

async fn cut_run_for(
    script: Vec<Vec<Step>>,
    p: PromptPlan,
    cut: u32,
    at: u64,
    votes_after: u64,
    for_a_message: bool,
) -> CutRun {
    let (client, _, prompts) = engine(Script::new(script), OPUS_US);
    let interrupt = Interrupt::new();
    let activity = Activity::new();
    let mut client = client
        .with_activity(activity.clone())
        .with_interrupt(interrupt.clone(), Duration::from_secs(10));
    let rec = EventRecorder::new("run1", "direct");
    let hooks = Hooks::new(vec![Arc::new(Cuts {
        interrupt,
        cut,
        at,
        votes_after,
        for_a_message,
    })]);
    let mut collector = DirectCollector::new(rec.clone()).with_hooks(hooks);
    let mut host = Audited(Arc::default());
    let end = run_direct_stages(
        &mut client,
        &mut collector,
        &activity,
        &p,
        &NoProbe,
        None,
        &mut host,
    )
    .await;
    let digests = host.0.0.lock().unwrap().clone();
    CutRun {
        end,
        prompts,
        rec,
        digests,
    }
}

/// The end as the summary says it.
fn said(end: &DriverEnd) -> Classified {
    with_waiting(
        with_cancel_followed(classify(&end.raw), end.cancel_followed.as_deref()),
        end.waiting.as_deref(),
    )
}

// ---- the retries ---------------------------------------------------------------------------------------------------------------------------

/// The session before spent the retries it left. The model works for hours, and one provider error follows: the run has its retries again, as a
/// first session has.
#[tokio::test(start_paused = true)]
async fn i1512_work_in_the_first_prompt_of_a_later_session_gives_the_carried_retries_back() {
    for used in [0, 1, 3] {
        let mut script = vec![works_then_fails()];
        script.extend(failing(9));
        let run = drive(Script::new(script), one_route(3, used), None).await;
        assert_eq!(
            texts(&run).len(),
            4,
            "the prompt and three resumes, {used} carried over"
        );
        assert_eq!(
            classify(&run.end.raw).outcome,
            DirectOutcome::StoppedProviderError
        );
    }
}

/// What stays: with no work the chain of the session before goes on.
#[tokio::test(start_paused = true)]
async fn i1512_without_work_the_carried_retries_stay_spent() {
    // Text alone before an error is no answer: a stream that breaks after a few words each time would never end.
    for first in [fails(), vec![say("Let me look."), Step::Pause(30), down()]] {
        for (used, prompts) in [(0, 4), (2, 2), (3, 1)] {
            let mut script = vec![first.clone()];
            script.extend(vec![first.clone(); 9]);
            let run = drive(Script::new(script), one_route(3, used), None).await;
            assert_eq!(texts(&run).len(), prompts, "{used} carried over");
        }
    }
}

/// The same rule inside one session of a run with one route: each stretch of work gives the retries back, so single errors hours apart never add up.
#[tokio::test(start_paused = true)]
async fn i1512_work_between_errors_gives_the_retries_back_in_every_prompt() {
    let mut script = vec![works_then_fails(); 6];
    script.push(done("All done."));
    let run = drive(Script::new(script), one_route(1, 0), None).await;
    assert_eq!(texts(&run).len(), 7);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// Issue 1517: with another usable route short work does not give the resumes of the route back, so the run moves on after them; each route has its
/// own. Long work does: `i1517_errors_an_hour_apart_keep_the_route`.
#[tokio::test(start_paused = true)]
async fn i1517_work_does_not_give_the_resumes_of_a_route_back_beside_another_one() {
    let mut p = plan(four());
    p.retry = RetryPolicy::new(1, Duration::from_secs(5));
    let mut short = vec![Step::Pause(120)];
    short.extend(completed_call("w1", "make test"));
    short.push(down());
    let mut script = vec![short; 3];
    script.push(done("All done."));
    let run = drive(Script::new(script), p, None).await;
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_GLOBAL, OPUS_GLOBAL]
    );
    assert_eq!(set_calls(&run), [OPUS_GLOBAL]);
}

/// The engine's own idle limit ends a request after work. With another route the count of `idle_timeout_retries` holds over the work, so the run
/// moves on (issue 1139); with one route it has nowhere to go, and the work gives the retries back.
#[tokio::test(start_paused = true)]
async fn i1512_idle_timeouts_after_work_move_the_run_and_never_end_it() {
    let mut idle = vec![Step::Pause(60)];
    idle.extend(completed_call("w1", "make test"));
    idle.push(Step::Fail(
        "Internal error: The operation timed out.",
        json!({}),
    ));
    let mut script = vec![idle.clone(); 2];
    script.push(done("All done."));
    let run = drive(Script::new(script), plan(four()), None).await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_GLOBAL]);

    let mut script = vec![idle; 6];
    script.push(done("All done."));
    let run = drive(Script::new(script), one_route(1, 0), None).await;
    assert_eq!(texts(&run).len(), 7);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// A request the provider refuses for what it holds comes back at once, also after a call. Such a failure right after another one gives nothing
/// back, so the run does not ask the same until its time ends; after long work it is a new failure.
#[tokio::test(start_paused = true)]
async fn i1512_a_refusal_that_comes_back_at_once_is_not_asked_for_ever() {
    let refused = |work_s: u64| {
        let mut v = vec![Step::Pause(work_s)];
        v.extend(completed_call("w1", "make test"));
        v.push(Step::Fail(
            "Internal error: Malformed input request",
            json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
        ));
        v
    };
    for (work_s, prompts) in [(10, 2), (800, 7)] {
        let mut script = vec![refused(work_s); 6];
        script.push(done("All done."));
        let run = drive(Script::new(script), one_route(3, 0), None).await;
        assert_eq!(texts(&run).len(), prompts, "{work_s} s of work each time");
    }
}

/// The provider failed a prompt in which a tool call had completed: the outage before it is over, so its notice closes at that failure.
#[tokio::test(start_paused = true)]
async fn i1512_work_before_an_error_closes_the_outage_notice() {
    let words = vec![say("Let me look."), Step::Pause(5), down()];
    let mut work = completed_call("w1", "make test");
    work.extend([Step::Pause(5), down()]);
    for (what, prompt, answered) in [("words", words, false), ("work", work, true)] {
        let mut p = plan(four());
        p.retry = RetryPolicy::new(0, Duration::from_secs(5));
        let mut f = FailoverPlan::new(four()[..2].to_vec());
        f.fallback_retries = 0;
        f.wait_base = Duration::from_secs(60);
        f.notice_after = Duration::from_secs(30);
        p.failover = Some(f);
        let run = cut_run(vec![fails(), fails(), prompt, done("All done.")], p, 99).await;
        let kinds = run.kinds();
        let at = |k: &str| kinds.iter().rposition(|x| x == k);
        assert!(at("needs-input").is_some(), "TRIGGER PRESENT: {kinds:?}");
        assert_eq!(
            at("input-closed") < at("provider-switch"),
            answered,
            "{what}: {kinds:?}"
        );
    }
}

/// The engine stopped its own prompt after the model had worked: the outage before it is over too. The stop keeps its own count.
#[tokio::test(start_paused = true)]
async fn i1512_an_engines_own_stop_after_work_gives_the_retries_back() {
    let mut script = vec![fails(), loop_guard_stop(5)];
    script.extend(failing(9));
    let run = drive(Script::new(script), one_route(1, 0), None).await;
    assert_eq!(
        texts(&run).len(),
        4,
        "the error, its resume that the engine stopped, the resume of that, and one resume again"
    );
}

/// The stored tries say where the model had worked, so the next session counts only the outage that is still going on.
#[tokio::test(start_paused = true)]
async fn i1512_the_stored_tries_count_only_the_outage_that_goes_on() {
    // Three resumes; the time ends in the wait for the next try.
    let counted = |script: Vec<Vec<Step>>, limit: u64| async move {
        let mut p = one_route(3, 0);
        p.retry = RetryPolicy::new(3, Duration::from_secs(600));
        p.timeout = Duration::from_secs(limit);
        let run = drive(Script::new(script), p, None).await;
        assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedTimeout);
        assert!(
            run.end.waiting.is_some(),
            "TRIGGER PRESENT: between two tries"
        );
        resumes_counted(&run.end.attempts, OPUS_US)
    };
    assert_eq!(
        counted(failing(9), 900).await,
        Some(2),
        "two failures in a row"
    );
    assert_eq!(
        counted(vec![fails(), works_then_fails(), fails()], 2_100).await,
        Some(1),
        "the work came between the failures"
    );
    assert_eq!(
        counted(vec![fails(), works_then_fails(), fails(), fails()], 2_700).await,
        Some(2),
        "the failure that ended the work and the one after it"
    );
}

// ---- a `now` message -----------------------------------------------------------------------------------------------------------------------

/// The ways a cut prompt shows an answer, and the ones that show none.
fn cut_prompts() -> [(&'static str, Vec<Step>, bool); 6] {
    let thought = Step::Update(
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "First the tests."}}),
    );
    let call = Step::Update(
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "run", "kind": "execute", "status": "pending"}),
    );
    let cut = |mut v: Vec<Step>| {
        v.extend([Step::Pause(4), Step::Cancelled]);
        v
    };
    [
        ("nothing", cut(vec![]), false),
        ("blank text", cut(vec![say(" \n")]), false),
        ("text", cut(vec![say("Let me look.")]), true),
        ("thoughts", cut(vec![thought]), true),
        ("a tool call", cut(vec![call]), true),
        (
            "finished work",
            cut(completed_call("w1", "make test")),
            true,
        ),
    ]
}

/// Two resumes. The first went to the prompt the message cut. A model that had begun to answer gives both back to the message's prompt; a prompt
/// cut before any sign of the model leaves it one.
#[tokio::test(start_paused = true)]
async fn i1512_a_model_that_answered_when_it_was_cut_gives_the_retries_back() {
    for (what, prompt, answered) in cut_prompts() {
        let mut script = vec![fails(), prompt];
        script.extend(failing(9));
        let run = cut_run(script, one_route(2, 0), 2).await;
        assert_eq!(
            run.prompts(),
            if answered { 5 } else { 4 },
            "cut after {what}"
        );
        assert_eq!(
            run.end.attempts[1].result,
            DirectAttemptResult::Ok,
            "TRIGGER PRESENT: the engine acknowledged the cancel"
        );
    }
}

/// With another route, a silent prompt that a message cuts after the longest wait counts as answered too: the route had taken the request.
#[tokio::test(start_paused = true)]
async fn i1512_a_long_silent_prompt_that_was_cut_gives_the_retries_back() {
    for (work_s, on_the_model) in [(200, 4), (400, 5)] {
        let mut p = plan(four());
        p.retry = RetryPolicy::new(2, Duration::from_secs(5));
        let mut script = vec![fails(), vec![Step::Pause(work_s), Step::Cancelled]];
        script.extend(failing(9));
        script.push(done("All done."));
        let run = cut_run_at(script, p, 2, work_s - 5, 0).await;
        let models = run.prompts.lock().unwrap().clone();
        let first = models.iter().take_while(|(_, m)| m == OPUS_US).count();
        assert_eq!(first, on_the_model, "{work_s} s of work");
    }
}

/// The engine did not answer the message's cancel within the grace: the same rule. A model that had shown nothing leaves the message's prompt the
/// one resume that is left.
#[tokio::test(start_paused = true)]
async fn i1512_an_interrupt_the_engine_does_not_answer_gives_the_retries_back_only_after_an_answer()
{
    for (prompt, prompts) in [
        (vec![Step::Pause(15)], 4),
        (vec![say("Let me look."), Step::Pause(15)], 5),
    ] {
        let mut script = vec![fails(), prompt];
        script.extend(failing(9));
        let run = cut_run(script, one_route(2, 0), 2).await;
        assert_eq!(run.prompts(), prompts, "{:?}", run.end.attempts);
    }
}

/// Which ends of an interrupted prompt leave the chain to the next one: the engine acknowledged the cancel or did not answer it. A provider error
/// after an interrupt for no message ends the stage, and a dead engine is restarted with a chain of its own.
#[tokio::test(start_paused = true)]
async fn i1512_an_interrupt_hands_the_chain_over_only_when_the_cancel_ended_the_prompt() {
    for (what, end, handed) in [
        ("acknowledged", vec![Step::Pause(5), Step::Cancelled], true),
        ("not answered", vec![Step::Pause(15)], true),
        ("the provider's error", vec![Step::Pause(5), down()], false),
        ("a dead engine", vec![Step::Pause(5), Step::Close], false),
    ] {
        let (client, _, _) = engine(Script::new(vec![fails(), end]), OPUS_US);
        let interrupt = Interrupt::new();
        let activity = Activity::new();
        let mut client = client
            .with_activity(activity.clone())
            .with_interrupt(interrupt.clone(), Duration::from_secs(10));
        let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct")).with_hooks(
            Hooks::new(vec![Arc::new(Cuts {
                interrupt,
                cut: 2,
                at: 2,
                votes_after: 0,
                for_a_message: false,
            })]),
        );
        let mut record = FailoverRecord::default();
        let _ = prompt_with_retry(
            &mut client,
            &mut collector,
            &activity,
            "s-1",
            "Add percent_change",
            &one_route(3, 0),
            &mut Vec::new(),
            &mut record,
        )
        .await;
        assert_eq!(record.handed.is_some(), handed, "{what}");
    }
}

/// A brake of the goal loop cut the resume and the provider failed it: the run ends at that error, as with no failure before it.
#[tokio::test(start_paused = true)]
async fn i1512_a_brake_that_meets_the_providers_error_ends_the_run_there() {
    let script = vec![fails(), vec![Step::Pause(5), down()], done("never")];
    let run = cut_run_for(script, one_route(3, 0), 2, 2, 0, false).await;
    assert_eq!(run.prompts(), 2);
    assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedProviderError);
}

/// Issue 1517: the engine answered the message's cancel with the provider's error. What the model wrote or called before it is an answer, as when the
/// engine acknowledges the cancel: the resume the first failure took is given back, and the error itself takes one, so the message's prompt has one
/// more. With no sign of the model both are spent.
#[tokio::test(start_paused = true)]
async fn i1517_an_answer_before_the_error_that_answers_an_interrupt_gives_the_retries_back() {
    for (what, mut prompt, answered) in cut_prompts() {
        *prompt.last_mut().unwrap() = down();
        let mut script = vec![fails(), prompt];
        script.extend(failing(9));
        let run = cut_run(script, one_route(2, 0), 2).await;
        assert_eq!(
            run.prompts.lock().unwrap()[2].0,
            MESSAGE,
            "TRIGGER PRESENT: the message goes out after the error"
        );
        assert_eq!(
            run.prompts(),
            if answered { 4 } else { 3 },
            "the error came after {what}"
        );
    }
}

/// A message that cuts the last try of a spent budget starts no new one when the model wrote nothing in it.
#[tokio::test(start_paused = true)]
async fn i1493_a_spent_budget_is_not_refilled_by_a_now_message() {
    let script = vec![fails(), vec![Step::Pause(4), down()], done("never")];
    let run = cut_run(script, one_route(1, 0), 2).await;
    assert_eq!(run.prompts(), 2, "the message is not sent");
    assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedProviderError);
}

/// Issue 1517: that answer closes the notice of an outage too, before the message's prompt fails.
#[tokio::test(start_paused = true)]
async fn i1517_an_answer_before_the_error_that_answers_an_interrupt_closes_the_outage_notice() {
    for (what, mut prompt, answered) in cut_prompts() {
        *prompt.last_mut().unwrap() = down();
        let mut p = plan(four());
        p.retry = RetryPolicy::new(1, Duration::from_secs(5));
        let mut f = FailoverPlan::new(four()[..2].to_vec());
        f.fallback_retries = 0;
        f.wait_base = Duration::from_secs(60);
        f.notice_after = Duration::from_secs(30);
        p.failover = Some(f);
        // The prompt, its resume and the other route fail; after the wait the cut prompt, then the message's.
        let mut script = failing(3);
        script.extend([prompt, fails(), done("All done.")]);
        let run = cut_run(script, p, 4).await;
        let kinds = run.kinds();
        let count = |k: &str| kinds.iter().filter(|x| *x == k).count();
        assert!(count("needs-input") > 0, "TRIGGER PRESENT: {kinds:?}");
        let closed = kinds.iter().position(|k| k == "input-closed");
        let last_failure = kinds.iter().rposition(|k| k.starts_with("provider-"));
        assert_eq!(
            closed < last_failure,
            answered,
            "the error came after {what}: {kinds:?}"
        );
        if !answered {
            // One notice, open until the message's prompt is answered.
            assert_eq!((count("needs-input"), count("input-closed")), (1, 1));
        }
    }
}

/// Issue 1517: a try as long as the longest wait in which the model wrote and called nothing shows no route that works well, also when a message cut
/// it: the count of the route stays, and the message goes out on the next one. With a word or a call the count starts at 0.
#[tokio::test(start_paused = true)]
async fn i1517_a_long_silent_try_that_a_message_cuts_does_not_keep_the_route() {
    for (what, begins, route) in [
        ("nothing", Vec::new(), OPUS_GLOBAL),
        ("a word", vec![say("Let me look.")], OPUS_US),
        ("a call", completed_call("w1", "make test"), OPUS_US),
    ] {
        let mut script = failing(3);
        script.push([begins, vec![Step::Pause(310), down()]].concat());
        script.push(done("All done."));
        let run = cut_run_at(script, plan(four()), 4, 305, 0).await;
        let prompts = run.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 5, "{what}");
        assert_eq!(prompts[3].1, OPUS_US, "TRIGGER PRESENT: {what}");
        assert_eq!(
            (prompts[4].0.as_str(), prompts[4].1.as_str()),
            (MESSAGE, route),
            "{what}"
        );
    }
}

/// What stays: a request the provider refuses at once gives nothing back, also when it answers the message's cancel after a few words. The one
/// resume of such a failure went to the failure before it, so the run ends there.
#[tokio::test(start_paused = true)]
async fn i1517_a_quick_refusal_that_answers_an_interrupt_gives_nothing_back() {
    let refused = Step::Fail(
        "Internal error: Malformed input request",
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
    );
    let script = vec![
        fails(),
        vec![say("Let me look."), Step::Pause(4), refused],
        done("never"),
    ];
    let run = cut_run(script, one_route(2, 0), 2).await;
    assert_eq!(run.prompts(), 2);
    assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedProviderError);
}

/// The same for the retries the session before spent: a cut first prompt.
#[tokio::test(start_paused = true)]
async fn i1512_a_cut_first_prompt_gives_the_carried_retries_back_only_after_an_answer() {
    for (what, prompt, answered) in cut_prompts() {
        let mut script = vec![prompt];
        script.extend(failing(9));
        let run = cut_run(script, one_route(2, 1), 1).await;
        assert_eq!(
            run.prompts(),
            if answered { 4 } else { 3 },
            "cut after {what}"
        );
    }
}

/// Every route was down long enough for the notice. The model's answer in the cut prompt closes it; a prompt cut before any answer leaves it
/// open until the message's prompt is answered.
#[tokio::test(start_paused = true)]
async fn i1512_an_answer_in_a_cut_prompt_closes_the_outage_notice() {
    for (what, prompt, answered) in cut_prompts() {
        let mut p = plan(four());
        p.retry = RetryPolicy::new(0, Duration::from_secs(5));
        let mut f = FailoverPlan::new(four()[..2].to_vec());
        f.fallback_retries = 0;
        f.wait_base = Duration::from_secs(60);
        f.notice_after = Duration::from_secs(30);
        p.failover = Some(f);
        // Both routes, the wait, the cut prompt, then the message's: the first failure of it comes before its answer.
        let run = cut_run(
            vec![fails(), fails(), prompt, fails(), done("All done.")],
            p,
            3,
        )
        .await;
        let kinds = run.kinds();
        let at = |k: &str| kinds.iter().rposition(|x| x == k);
        assert!(at("needs-input").is_some(), "TRIGGER PRESENT: {kinds:?}");
        let closed = at("input-closed").unwrap_or_else(|| panic!("{what}: {kinds:?}"));
        let failed_after = at("provider-switch").unwrap();
        assert_eq!(
            closed < failed_after,
            answered,
            "cut after {what}: {kinds:?}"
        );
    }
}

/// The next session's count goes over a prompt that was cut before an answer and ends at one cut after it.
#[tokio::test(start_paused = true)]
async fn i1512_the_stored_tries_count_over_a_cut_prompt_with_no_answer() {
    for (what, prompt, answered) in cut_prompts() {
        let mut p = one_route(5, 0);
        p.retry = RetryPolicy::new(5, Duration::from_secs(600));
        p.timeout = Duration::from_secs(900);
        let run = cut_run(vec![fails(), prompt, fails(), fails()], p, 2).await;
        assert!(
            run.end.waiting.is_some(),
            "TRIGGER PRESENT: between two tries"
        );
        assert_eq!(
            resumes_counted(&run.end.attempts, OPUS_US),
            Some(if answered { 1 } else { 2 }),
            "cut after {what}: {:?}",
            run.end.attempts
        );
    }
}

/// The same when the engine did not answer the cancel within the grace.
#[tokio::test(start_paused = true)]
async fn i1512_the_stored_tries_count_over_a_prompt_whose_cancel_got_no_answer() {
    for (prompt, counted) in [
        (vec![Step::Pause(15)], 2),
        (vec![say("Let me look."), Step::Pause(15)], 1),
    ] {
        let mut p = one_route(5, 0);
        p.retry = RetryPolicy::new(5, Duration::from_secs(600));
        p.timeout = Duration::from_secs(900);
        let run = cut_run(vec![fails(), prompt, fails(), fails()], p, 2).await;
        assert!(
            run.end.waiting.is_some(),
            "TRIGGER PRESENT: between two tries"
        );
        assert_eq!(
            resumes_counted(&run.end.attempts, OPUS_US),
            Some(counted),
            "{:?}",
            run.end.attempts
        );
    }
}

/// The engine took the message's cancel, and the session's time ended before the message went out: the time limit, whether or not the engine
/// acknowledged. Nobody stopped the run.
#[tokio::test(start_paused = true)]
async fn i1512_an_interrupt_as_the_time_ends_is_the_time_limit() {
    let acknowledged = vec![say("Let me look."), Step::Pause(97), Step::Cancelled];
    for (what, prompt, at) in [
        ("acknowledged", acknowledged, 95),
        ("not acknowledged", vec![Step::Hang], 80),
        ("the limit comes in the grace", vec![Step::Hang], 95),
    ] {
        let mut p = one_route(3, 0);
        p.timeout = Duration::from_secs(100);
        let run = cut_run_at(vec![prompt, done("never")], p, 1, at, 30).await;
        assert_eq!(run.prompts(), 1);
        let c = said(&run.end);
        assert_eq!(c.outcome, DirectOutcome::StoppedTimeout, "{what}: {c:?}");
        assert_eq!(run.end.waiting, None, "no failure came before");
        let last = run.digests.values().next_back().unwrap();
        assert_eq!(last["harness"]["outcome"], "stopped_timeout", "{what}");
    }
}

/// Sends the message once, after the first prompt's answer.
struct SendsAfterTheAnswer(std::sync::atomic::AtomicBool);

impl DirectHook for SendsAfterTheAnswer {
    fn name(&self) -> &'static str {
        "i1512-sends-after-the-answer"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        let first = !self.0.swap(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if first {
                TurnVote::Prompt(MESSAGE.to_string())
            } else {
                TurnVote::Done
            }
        })
    }
}

/// What stays: a finished turn is an answer. The prompt after it has every retry, though the turn before used one.
#[tokio::test(start_paused = true)]
async fn i1512_the_prompt_after_a_finished_turn_has_every_retry() {
    let mut script = vec![fails(), done("The first part is done.")];
    script.extend(failing(9));
    let hook = Arc::new(SendsAfterTheAnswer(false.into()));
    let run = drive_with(
        Script::new(script),
        one_route(1, 0),
        None,
        Hooks::new(vec![hook]),
    )
    .await;
    assert_eq!(
        texts(&run).len(),
        4,
        "the prompt, its resume, the message and one resume"
    );
}

/// What stays: an interrupt with time left sends the message.
#[tokio::test(start_paused = true)]
async fn i1512_an_interrupt_with_time_left_sends_the_message() {
    let run = cut_run(
        vec![vec![Step::Pause(5), Step::Cancelled], done("All done.")],
        one_route(3, 0),
        1,
    )
    .await;
    assert_eq!(run.prompts.lock().unwrap()[1].0, MESSAGE);
    assert_eq!(said(&run.end).outcome, DirectOutcome::ReportedDone);
}

// ---- a cancel while the ladder asks or switches routes -------------------------------------------------------------------------------------

/// A small test request that takes `after` seconds to answer.
#[derive(Debug)]
struct Slow(u64, ProbeAnswer);

impl RouteProbe for Slow {
    fn probe<'a>(&'a self, _route: &'a Route) -> agentd::BoxFuture<'a, ProbeAnswer> {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(self.0)).await;
            self.1.clone()
        })
    }
}

/// The user cancels `at` seconds into a run whose first prompt ends in `first` at once and whose model gets no resume.
async fn cancelled_in_the_ladder(
    first: Vec<Step>,
    f: FailoverPlan,
    setting: Setting,
    at: u64,
) -> (DriverEnd, usize, Duration) {
    let began = tokio::time::Instant::now();
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(at)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let mut p = plan(four());
    p.retry = RetryPolicy::new(0, Duration::from_secs(5));
    p.cancel = Some(controls.subscribe());
    p.failover = Some(f);
    let mut script = Script::new(vec![first, done("never"), done("never")]);
    script.setting = setting;
    let run = drive(script, p, Some(controls)).await;
    let sent = texts(&run).len();
    (run.end, sent, began.elapsed())
}

/// The cancel comes while a route is asked (it answers, it is down, it is refused), while the engine is asked to switch, and while the routes are
/// asked after a wait. No further prompt goes out, the stop is the user's, and the detail names the failure the run was working on.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_routes_are_asked_or_switched_names_the_failure() {
    let two = || FailoverPlan::new(four()[..2].to_vec());
    let asked = |a: ProbeAnswer| two().with_probe(Arc::new(Slow(20, a)));
    let mut after_a_wait = asked(ProbeAnswer::Down("503".into()));
    after_a_wait.wait_base = Duration::from_secs(30);
    for (what, f, setting, at) in [
        (
            "it answers",
            asked(ProbeAnswer::Healthy),
            Setting::Accept,
            10,
        ),
        (
            "it is down",
            asked(ProbeAnswer::Down("503".into())),
            Setting::Accept,
            10,
        ),
        (
            "it is refused",
            asked(ProbeAnswer::Refused("403".into())),
            Setting::Accept,
            10,
        ),
        ("the switch", two(), Setting::Silent, 10),
        ("after a wait", after_a_wait, Setting::Accept, 60),
    ] {
        let asks = f.probe.is_some();
        let (end, sent, took) = cancelled_in_the_ladder(fails(), f, setting, at).await;
        // The cancel ends a small test request at once; the engine gets its time to answer a switch.
        let most = if asks { at + 1 } else { at + 30 };
        assert!(took <= Duration::from_secs(most), "{what}: {took:?}");
        assert_eq!(sent, 1, "{what}: no prompt goes out after the cancel");
        let c = said(&end);
        assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{what}: {c:?}");
        let d = c.detail.unwrap_or_default();
        assert!(
            d.starts_with("the user's cancel followed this failure")
                && d.contains("Service unavailable"),
            "{what}: {d}"
        );
    }
}

/// Counts the looks at the disks, which have room.
#[derive(Debug, Default)]
struct Looks(AtomicU32);

impl DiskProbe for Looks {
    fn measure(&self) -> agentd::BoxFuture<'_, Reading> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Reading::default() })
    }
}

/// Issue 1524: the cancel came while the ladder asked a route. It is seen right after the walk over the routes: the run is at no further prompt
/// boundary, which would look at the disks once more.
#[tokio::test(start_paused = true)]
async fn i1524_a_cancel_in_the_walk_over_the_routes_reaches_no_further_prompt_boundary() {
    let (up, signal) = tokio::sync::watch::channel(false);
    let looks = Arc::new(Looks::default());
    let mut p = plan(four());
    p.retry = RetryPolicy::new(0, Duration::from_secs(5))
        .with_disk(DiskCheck::new(looks.clone(), Limits::default()));
    p.failover =
        Some(FailoverPlan::new(four()).with_probe(Arc::new(Slow(20, ProbeAnswer::Healthy))));
    p.cancel = Some(signal);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        up.send_replace(true);
        std::future::pending::<()>().await;
    });
    let run = drive(Script::new(vec![fails()]), p, None).await;
    assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(
        looks.0.load(Ordering::SeqCst),
        2,
        "before the prompt and after its error"
    );
}

/// Raises the user's cancel at the first event the predicate picks.
struct CancelsWhen<F>(tokio::sync::watch::Sender<bool>, F);

impl<F: Fn(&Event<'_>) -> bool + Send + Sync> DirectHook for CancelsWhen<F> {
    fn name(&self) -> &'static str {
        "i1512-cancels-when"
    }

    fn on_event(&self, event: &Event<'_>) {
        if (self.1)(event) {
            self.0.send_replace(true);
        }
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        if wire.msg["method"] == "session/set_config_option" {
            self.0.send_replace(true);
        }
    }
}

/// The cancel comes right after the provider's error, before the ladder acts: the engine is asked for no switch.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_right_after_the_error_asks_for_no_switch() {
    let (up, signal) = tokio::sync::watch::channel(false);
    let mut p = plan(four());
    p.retry = RetryPolicy::new(0, Duration::from_secs(5));
    p.failover = Some(FailoverPlan::new(four()[..2].to_vec()));
    p.cancel = Some(signal);
    let hook = CancelsWhen(up, |e: &Event<'_>| matches!(e, Event::PromptReplied(_)));
    let script = Script::new(vec![fails(), done("never")]);
    let run = drive_with(script, p, None, Hooks::new(vec![Arc::new(hook)])).await;
    assert_eq!(texts(&run).len(), 1);
    assert!(set_calls(&run).is_empty(), "{:?}", set_calls(&run));
    assert_eq!(said(&run.end).outcome, DirectOutcome::StoppedByUser);
}

/// The session leaves a blocked model before its next prompt, the engine takes the switch, and the cancel came meanwhile: no prompt goes out.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_a_blocked_model_is_left_sends_no_prompt() {
    let (client, _, prompts) = engine(Script::new(vec![done("never")]), OPUS_US);
    let (up, signal) = tokio::sync::watch::channel(false);
    let hooks = Hooks::new(vec![Arc::new(CancelsWhen(up, |_: &Event<'_>| false))]);
    let activity = Activity::new();
    let mut client = client
        .with_activity(activity.clone())
        .with_cancel(signal.clone(), Duration::from_secs(10))
        .with_tap(hooks.tap().unwrap());
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).blocking(&[OPUS_US.to_string()]));
    p.cancel = Some(signal);
    let mut record = FailoverRecord {
        blocked_models: vec![OPUS_US.to_string()],
        ..FailoverRecord::default()
    };
    let _ = prompt_with_retry(
        &mut client,
        &mut DirectCollector::new(EventRecorder::new("run1", "direct")).with_hooks(hooks),
        &activity,
        "s-1",
        "Go on",
        &p,
        &mut Vec::new(),
        &mut record,
    )
    .await;
    assert_eq!(
        record.switches.len(),
        1,
        "TRIGGER PRESENT: the engine took the switch"
    );
    assert_eq!(prompts.lock().unwrap().len(), 0);
    assert!(
        record
            .stage
            .cancel_followed
            .unwrap_or_default()
            .contains("content filter")
    );
}

/// The provider refused the run's model and the engine does not take the one route that is left: without the cancel the run would end there. The cancel
/// came while the engine was asked, so it is the user's stop.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_the_last_route_is_refused_is_the_users_stop() {
    let refused = vec![Step::Fail(
        "Internal error: The provided model identifier is invalid.",
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
    )];
    let two = FailoverPlan::new(four()[..2].to_vec());
    let (end, sent, _) = cancelled_in_the_ladder(refused, two, Setting::Silent, 10).await;
    assert_eq!(sent, 1);
    let c = said(&end);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{c:?}");
    assert!(c.detail.unwrap_or_default().contains("model identifier"));
}

/// The same while the engine is asked for a lower reasoning level that it does not take, in a run with no other model.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_the_level_is_refused_is_the_users_stop() {
    let blocked = vec![Step::Fail(
        "Internal error: Model returned no content because the response was blocked by a content filter.",
        json!({}),
    )];
    let mut script = Script::new(vec![blocked]);
    script.setting = Setting::Silent;
    let (client, _, _) = engine(script, OPUS_US);
    let (up, signal) = tokio::sync::watch::channel(false);
    let activity = Activity::new();
    let mut client = client
        .with_activity(activity.clone())
        .with_cancel(signal.clone(), Duration::from_secs(10));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        up.send_replace(true);
        std::future::pending::<()>().await;
    });
    let mut p = one_route(3, 0);
    p.cancel = Some(signal);
    let mut record = FailoverRecord {
        effort: Some(SessionEffort {
            config_id: "effort".into(),
            level: "xhigh".into(),
        }),
        ..FailoverRecord::default()
    };
    let ended = prompt_with_retry(
        &mut client,
        &mut DirectCollector::new(EventRecorder::new("run1", "direct")),
        &activity,
        "s-1",
        "Add percent_change",
        &p,
        &mut Vec::new(),
        &mut record,
    )
    .await;
    assert_eq!(
        ended.map(|(d, _)| d.stop_reason).ok().as_deref(),
        Some("cancelled")
    );
    let words = record.stage.cancel_followed.unwrap_or_default();
    assert!(words.contains("content filter"), "{words}");
}

/// The engine stopped its own prompt and the route is asked whether it was a provider failure. The cancel ends that question at once, and the stop
/// stays the engine's: no failure is named.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_an_unexplained_stop_is_looked_into_ends_it_at_once() {
    let f = FailoverPlan::new(four()[..2].to_vec())
        .with_probe(Arc::new(Slow(20, ProbeAnswer::Down("503".into()))));
    let (end, sent, took) =
        cancelled_in_the_ladder(vec![Step::Cancelled], f, Setting::Accept, 10).await;
    assert_eq!(sent, 1);
    assert!(took <= Duration::from_secs(11), "{took:?}");
    let c = said(&end);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{c:?}");
    assert_eq!(c.detail, None);
}

/// Raises the user's cancel when the ladder asks the modules for words to send with the resume (the message module claims a message there).
struct CancelsAtTheResume(Arc<TurnControls>);

impl DirectHook for CancelsAtTheResume {
    fn name(&self) -> &'static str {
        "i1512-cancels-at-the-resume"
    }

    fn on_resume<'a>(&'a self, _ask: &'a ResumeAsk<'a>) -> agentd::BoxFuture<'a, Option<String>> {
        self.0.deliver(&[PendingControl::Cancel]);
        Box::pin(async { Some(MESSAGE.to_string()) })
    }
}

/// The wait is over and the resume is being put together when the cancel comes: it does not go out. After a failure the stop names it; after the
/// engine's own stop there is none to name.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_the_resume_is_put_together_sends_no_prompt() {
    for (what, first, named) in [
        ("a failure", fails(), true),
        ("the engine's own stop", vec![Step::Cancelled], false),
    ] {
        let (controls, _) = TurnControls::new();
        let mut p = one_route(3, 0);
        p.cancel = Some(controls.subscribe());
        let hook = Arc::new(CancelsAtTheResume(controls.clone()));
        let script = Script::new(vec![first, vec![Step::Pause(5), Step::Cancelled]]);
        let run = drive_with(script, p, Some(controls), Hooks::new(vec![hook])).await;
        assert_eq!(
            texts(&run).len(),
            1,
            "{what}: no prompt goes out after the cancel"
        );
        let c = said(&run.end);
        assert_eq!(c.outcome, DirectOutcome::StoppedByUser, "{what}");
        let d = c.detail.unwrap_or_default();
        assert_eq!(
            d.starts_with("the user's cancel followed this failure")
                && d.contains("Service unavailable"),
            named,
            "{what}: {d}"
        );
    }
}

/// A cancel in the wait after the engine's own stop is the user's stop and names nothing: no try had failed.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_in_the_wait_after_the_engines_own_stop_names_no_failure() {
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let mut p = one_route(3, 0);
    p.retry = RetryPolicy::new(3, Duration::from_secs(60));
    p.cancel = Some(controls.subscribe());
    let run = drive(
        Script::new(vec![vec![Step::Cancelled], done("never")]),
        p,
        Some(controls),
    )
    .await;
    assert_eq!(texts(&run).len(), 1);
    let c = said(&run.end);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser);
    assert_eq!(c.detail, None);
}

/// What stays: a cancel while the next try is at work names no failure: the try had taken the place of the one that failed.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_the_next_try_works_names_no_failure() {
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let mut p = one_route(3, 0);
    p.cancel = Some(controls.subscribe());
    let script = Script::new(vec![fails(), vec![Step::Pause(60), Step::Cancelled]]);
    let run = drive(script, p, Some(controls)).await;
    let c = said(&run.end);
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser);
    assert_eq!(c.detail, None);
}
