//! Issue 1512: a `now` message cut a prompt, the engine answered with the provider's error, and the ladder left its next try to the message.
//! When the session's time ends before that prompt goes out, the run ends on its time limit as it does in the ladder's own wait, so the
//! next session follows, and the tries that the session's summary lists count there. A summary that lists none has nothing to count: the
//! next session says so and starts anew.
//!
//! Two whole sessions each, with the rig of `i1493_now_message_meets_a_provider_failure.rs`. Session 1 has 800 s, and the test moves the
//! runtime's clock to its end ([`jump`]) at a moment the wire or the log shows, so no test waits for a limit and a loaded host changes
//! nothing. The clock can be moved on a runtime of one thread only.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;
use crate::i1493_now_message_meets_a_provider_failure::{DOWN, Setup, cut, failing};
use crate::i1493fix_late_hand_out::{
    Doors, FIRST, OPUS_GLOBAL, Probe, Rig, SONNET, count, spec, until,
};

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, DriverCtl, Event, Hooks, StartupCtx, TurnVote};
use agentd::direct::messages::{MessagesHook, State};
use direct_messages_world::*;
use direct_support::{Answer, BUCKET, MODEL, RUN};
use harness_protocol::direct::{DirectOutcome, DirectSlice, InstructAction, s3 as keys};
use harness_protocol::runtime::{RepoSource, TurnOutcome};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::Duration;

/// The seconds of session 1: far more than a loaded host takes to the moment the test moves the clock.
const LIMIT_S: u32 = 800;
const GO_ON: &str = "direct turn retries go on:";
const ANEW: &str = "direct turn retries start anew:";

fn slice(last: bool) -> DirectSlice {
    DirectSlice {
        last,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    }
}

/// Moves the runtime's clock on by `d`; it runs with the real time before and after.
fn jump(d: Duration) {
    tokio::time::pause();
    let moved = std::pin::pin!(tokio::time::advance(d));
    // The first poll moves the clock; the rest of it only yields.
    let _ = moved.poll(&mut Context::from_waker(Waker::noop()));
    tokio::time::resume();
}

/// The moment just past the time limit of a session that starts now.
fn end_of_session() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(u64::from(LIMIT_S) + 5)
}

fn jump_to(end: tokio::time::Instant) {
    jump(end.saturating_duration_since(tokio::time::Instant::now()));
}

/// Moves the clock once agentd has written a log line that begins with `words` for the `n`-th time. The line and the wait it announces are
/// one step of the runtime's one thread.
async fn jump_at_line(r: &Rig, words: &str, n: usize, how: impl FnOnce()) {
    until(words, 60, || said(r, words) >= n, || r.why()).await;
    how();
}

async fn session_1(prompt: String) -> Rig {
    let mut r = Setup::new(prompt).rig().await;
    r.d.req.timeout_s = LIMIT_S;
    r.d.req.slice = Some(slice(false));
    r
}

/// Session 1, whose prompt `cut_at` a message cuts. The deadline passes at its turn end, so the message's prompt is not sent.
async fn ended_between_two_tries(more: &str, cut_at: usize) -> Rig {
    ended_between_two_tries_of(failing(DOWN, more), cut_at).await
}

async fn ended_between_two_tries_of(prompt: String, cut_at: usize) -> Rig {
    let r = session_1(prompt).await;
    let over = end_of_session();
    let at_turn_end = Arc::new(Probe {
        turn_end: Some(Arc::new(move || {
            jump_to(over);
            TurnVote::Done
        })),
        ..Probe::default()
    });
    let run = r.run(vec![at_turn_end], Vec::new());
    cut(&r, FIRST, cut_at).await;
    run.await.unwrap();
    assert_eq!(r.d.prompts_received().len(), cut_at, "{}", r.why());
    r
}

/// Session 1 ended on its time limit and hands the run over.
fn handed_over(r: &Rig) {
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedTimeout, "{}", r.why());
    assert_eq!(r.d.aws.complete()[0].handoff, Some(true), "{}", r.why());
}

/// Session 2 of the run, from what session 1 stored. Every prompt of it fails, so the count of its prompts shows its retry budget: with
/// three resumes, four prompts for a chain of its own.
async fn session_2(first: &Rig) -> Rig {
    let r = session_2_of(
        first,
        directive(&format!(
            r#"{{"work_ms": 40, "error": {DOWN}, "repeat": 9}}"#
        )),
    )
    .await;
    r.run(Vec::new(), Vec::new()).await.unwrap();
    r
}

/// Session 2 with the task `prompt`, ready to run.
async fn session_2_of(first: &Rig, prompt: String) -> Rig {
    let s1 = first.d.summary();
    let mut r = Setup::new(prompt).rig().await;
    for key in [
        keys::bundle_key_t(RUN, 1),
        keys::summary_key_t(RUN, 1),
        keys::snapshot_bundle_key_t(RUN, 1),
        keys::snapshot_json_key_t(RUN, 1),
    ] {
        r.d.aws.put(&key, first.d.aws.get(&key).unwrap());
    }
    r.d.req.turn = 2;
    r.d.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    r.d.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    r.d.req.slice = Some(DirectSlice {
        base_sha: s1.git.base_sha,
        restore_head: s1.git.head_sha,
        sessions_before: Some(1),
        ..slice(true)
    });
    r
}

fn said(r: &Rig, words: &str) -> usize {
    r.lines().iter().filter(|l| l.starts_with(words)).count()
}

#[tokio::test]
async fn i1512_the_tries_of_a_chain_with_no_next_prompt_count_in_the_next_session() {
    let first = ended_between_two_tries(r#", "repeat": 1"#, 2).await;
    handed_over(&first);
    let s = first.d.summary();
    assert_eq!(s.attempts.len(), 2, "{:?}", s.attempts);
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.contains("Service unavailable")),
        "the line names the failure the run was retrying: {:?}",
        s.detail
    );
    let second = session_2(&first).await;
    assert_eq!(
        second.d.prompts_received().len(),
        2,
        "two of the three resumes are used: {}",
        second.why()
    );
    assert_eq!(said(&second, GO_ON), 1, "{:#?}", second.lines());
}

/// The model was writing when the message cut the resume, and the engine acknowledged the cancel: the outage is over, so session 2 begins with all
/// its retries. (A prompt cut before any answer counts on: `i1512_work_gives_the_retries_back.rs`.)
#[tokio::test]
async fn i1512_an_answer_in_a_cut_prompt_leaves_the_next_session_no_chain() {
    let hears =
        format!(r#"{{"work_ms": 1500, "cancel_reply_ms": 1500, "error": {DOWN}, "repeat": 9}}"#);
    let first = ended_between_two_tries_of(directive(&hears), 2).await;
    handed_over(&first);
    assert!(
        first.engine_log().contains("stop=cancelled"),
        "TRIGGER PRESENT: {}",
        first.why()
    );
    let second = session_2(&first).await;
    assert_eq!(
        second.d.prompts_received().len(),
        4,
        "none of the three resumes is used: {}",
        second.why()
    );
    assert_eq!(said(&second, GO_ON) + said(&second, ANEW), 0);
}

/// A `now` message cut the first prompt, the engine acknowledged it, and the session's time ended before the message went out. No failure came
/// before. The session ends on its time limit, the next one starts, and its first prompt carries the message, once.
#[tokio::test]
async fn i1512_a_message_whose_interrupt_met_the_time_limit_goes_out_in_the_next_session() {
    let hears = directive(r#"{"work_ms": 20000, "cancel_reply_ms": 1500}"#);
    let first = ended_between_two_tries_of(hears, 1).await;
    assert!(
        first.engine_log().contains("stop=cancelled"),
        "TRIGGER PRESENT: {}",
        first.why()
    );
    handed_over(&first);
    assert_eq!(first.store.state("m1"), Some(State::Pending));
    let mut second = session_2_of(&first, "Add percent_change".to_string()).await;
    first.store.worker_lost();
    second.store = first.store.clone();
    second.doors = Doors::new(second.store.clone());
    second.hook = MessagesHook::new(second.doors.clone(), quick());
    second.run(Vec::new(), Vec::new()).await.unwrap();
    let carrying: Vec<usize> = [&first, &second]
        .iter()
        .map(|r| {
            r.d.prompts_received()
                .iter()
                .map(|p| p.matches(FIRST).count())
                .sum()
        })
        .collect();
    assert_eq!(carrying, [0, 1], "delivered once: {}", second.why());
    assert!(
        matches!(second.store.state("m1"), Some(State::Delivered { .. })),
        "{:?}",
        second.store.state("m1")
    );
    // `Rig::summary` reads the key of session 1; what session 2 told the service is its own end.
    assert_eq!(
        second.d.aws.complete()[0].outcome,
        Some(TurnOutcome::Completed)
    );
}

/// A session with one try lists none, so there is nothing to count.
#[tokio::test]
async fn i1512_a_chain_with_no_stored_try_starts_anew_and_the_log_says_so() {
    let first = ended_between_two_tries("", 1).await;
    handed_over(&first);
    assert!(first.d.summary().attempts.is_empty());
    let second = session_2(&first).await;
    assert_eq!(second.d.prompts_received().len(), 4, "{}", second.why());
    assert_eq!(said(&second, ANEW), 1, "{:#?}", second.lines());
}

/// What stays: the third try was at work when the session's time ended. The provider answered, so the failures before it count no more.
#[tokio::test]
async fn i1512_failures_before_a_prompt_at_work_do_not_count_in_the_next_session() {
    // The third prompt has no script left and works as long as the engine's default says.
    let mut r = Setup::new(directive(&format!(
        r#"{{"work_ms": 40, "error": {DOWN}, "repeat": 1}}"#
    )))
    .with_work_ms("60000")
    .rig()
    .await;
    r.d.req.timeout_s = LIMIT_S;
    r.d.req.slice = Some(slice(false));
    let over = end_of_session();
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the third prompt to be open",
        60,
        || count(&r.engine_log(), "prompt-open") >= 3,
        || r.why(),
    )
    .await;
    jump_to(over);
    run.await.unwrap();
    handed_over(&r);
    assert_eq!(r.d.summary().attempts.len(), 2, "TRIGGER PRESENT");
    let second = session_2(&r).await;
    assert_eq!(second.d.prompts_received().len(), 4, "{}", second.why());
    assert_eq!(said(&second, GO_ON) + said(&second, ANEW), 0);
}

/// The time limit comes in the ladder's own wait, with no message: the same end and the same count.
#[tokio::test]
async fn i1512_a_time_limit_in_the_wait_leaves_the_chain_too() {
    let mut setup = Setup::new(directive(&format!(
        r#"{{"work_ms": 40, "error": {DOWN}, "repeat": 9}}"#
    )));
    // Each wait takes 300 to 600 s: the first jump ends the first one, and the limit comes in the second.
    setup.pause = Duration::from_secs(600);
    let mut r = setup.rig().await;
    r.d.req.timeout_s = LIMIT_S;
    r.d.req.slice = Some(slice(false));
    let over = end_of_session();
    let run = r.run(Vec::new(), Vec::new());
    let failed = "direct turn provider failure:";
    jump_at_line(&r, failed, 1, || jump(Duration::from_secs(600))).await;
    jump_at_line(&r, failed, 2, || jump_to(over)).await;
    run.await.unwrap();
    handed_over(&r);
    assert_eq!(r.d.summary().attempts.len(), 2, "TRIGGER PRESENT");
    let second = session_2(&r).await;
    assert_eq!(second.d.prompts_received().len(), 2, "{}", second.why());
    assert_eq!(said(&second, GO_ON), 1, "{:#?}", second.lines());
}

/// Every route was down and the run waited for its next pass, which gives each route its resumes anew: the wait is no resume spent, so the
/// next session has all three.
#[tokio::test]
async fn i1512_a_wait_with_every_route_down_spends_no_resume_of_the_next_session() {
    let mut setup = Setup::new(directive(&format!(
        r#"{{"work_ms": 40, "error": {DOWN}, "repeat": 99}}"#
    )));
    setup.retries = 1;
    setup.failover = vec![spec(OPUS_GLOBAL)];
    // The wait takes 30 to 60 s, slept in pieces of at most 30 s: the jump ends one piece, and the limit comes in the next.
    setup.failover_wait = Duration::from_secs(60);
    let mut r = setup.rig().await;
    r.d.req.timeout_s = LIMIT_S;
    r.d.req.slice = Some(slice(false));
    let over = end_of_session();
    let run = r.run(Vec::new(), Vec::new());
    jump_at_line(&r, "direct turn every route failed:", 1, || jump_to(over)).await;
    run.await.unwrap();
    handed_over(&r);
    assert!(
        r.d.summary().failover.is_some_and(|f| f.passes > 0),
        "TRIGGER PRESENT: {}",
        r.why()
    );
    let second = session_2(&r).await;
    assert_eq!(
        second.d.prompts_received().len(),
        4,
        "three resumes: {}",
        second.why()
    );
    assert_eq!(said(&second, ANEW), 1, "{:#?}", second.lines());
}

/// A message cuts the first prompt of session 2 while the model writes, and the engine acknowledges it: the model answered, so the resumes
/// session 1 spent are given back.
#[tokio::test]
async fn i1512_an_answer_in_a_cut_first_prompt_gives_the_retries_of_the_session_before_back() {
    let first = ended_between_two_tries(r#", "repeat": 1"#, 2).await;
    handed_over(&first);
    let second = session_2_of(
        &first,
        directive(r#"{"work_ms": 9000, "cancel_reply_ms": 1500}"#),
    )
    .await;
    let run = second.run(Vec::new(), Vec::new());
    let message = format!(r#"Go on @fake{{"work_ms": 40, "error": {DOWN}, "repeat": 9}}"#);
    cut(&second, &message, 1).await;
    run.await.unwrap();
    assert_eq!(
        second.d.prompts_received().len(),
        5,
        "the first prompt, the message and three resumes: {}",
        second.why()
    );
}

// ---- a later prompt of the same machine ------------------------------------------------------------------------------------------------

/// A module that cuts prompt `cut` for a message and then has none to send (its store is gone, say).
struct SendsNothing {
    ctl: Mutex<Option<DriverCtl>>,
    cut: u32,
}

impl DirectHook for SendsNothing {
    fn name(&self) -> &'static str {
        "i1512-sends-nothing"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        *self.ctl.lock().unwrap() = Some(ctx.env.ctl.clone());
        Box::pin(async { Ok(()) })
    }

    fn on_event(&self, event: &Event<'_>) {
        if matches!(event, Event::PromptWritten { no } if *no == self.cut) {
            assert!(self.ctl.lock().unwrap().as_ref().unwrap().interrupt());
        }
    }

    fn interrupted_to_send(&self) -> bool {
        true
    }
}

async fn run_sending_nothing(r: &Rig, cut: u32) {
    let module: Arc<dyn DirectHook> = Arc::new(SendsNothing {
        ctl: Mutex::new(None),
        cut,
    });
    let deps = Deps {
        hooks: Some(Hooks::new(vec![module])),
        ..Deps::default()
    };
    agentd::direct::run_with(&r.d.app, r.d.req.clone(), &deps).await;
}

/// The run asks its user, and the prompt of the answer stands in the place of the resume the ladder had left: with one resume it gets none
/// of its own.
#[tokio::test]
async fn i1512_the_prompt_of_an_answer_goes_on_with_the_chain_no_message_took() {
    let answer = format!(r#"Go on @fake{{"work_ms": 40, "error": {DOWN}, "repeat": 9}}"#);
    let prompt = failing(DOWN, "");
    let mut setup = Setup::new(prompt.clone());
    setup.retries = 1;
    setup.window = Some(5);
    let r = setup.rig().await;
    r.d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(&answer),
    );
    run_sending_nothing(&r, 1).await;
    assert_eq!(
        r.d.prompts_received(),
        [prompt, answer],
        "no resume follows the prompt of the answer: {}",
        r.why()
    );
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedProviderError);
}

/// The models of the prompts of a run with one resume whose prompt `cut` ends in `error` with a try left, and whose user answers with a new
/// session. The new session's prompt quotes the task, so the engine runs the task's script again.
async fn models_with_a_new_session(error: &str, more: &str, cut: u32) -> Vec<String> {
    let mut setup = Setup::new(failing(error, more));
    setup.retries = 1;
    setup.window = Some(5);
    setup.failover = vec![spec(SONNET)];
    let r = setup.rig().await;
    r.d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::NewSessionWithPrompt).text("Go on"),
    );
    run_sending_nothing(&r, cut).await;
    let s = r.d.summary();
    assert_eq!(s.fresh_sessions.len(), 1, "{}", r.why());
    s.attempts.into_iter().filter_map(|a| a.model_id).collect()
}

/// The chain goes on in the fresh session: its first prompt has no resume left on the model.
#[tokio::test]
async fn i1512_a_fresh_session_goes_on_with_the_chain() {
    let models = models_with_a_new_session(DOWN, "", 1).await;
    assert_eq!(models[..3], [MODEL, MODEL, SONNET], "{models:?}");
}

/// A chain that left the model for a block of the content filter ends with the session whose history holds the block: in the fresh session
/// the model gets its resume. Each prompt text first meets a 503 (`fail_times`), then the block.
#[tokio::test]
async fn i1512_a_fresh_session_drops_a_chain_that_left_a_blocked_model() {
    let blocked = r#"{"message": "Internal error: Model returned no content because the response was blocked by a content filter."}"#;
    let models = models_with_a_new_session(blocked, r#", "fail_times": 1, "repeat": 1"#, 2).await;
    assert_eq!(models[..4], [MODEL; 4], "{models:?}");
}
