//! Issue 1493: a `now` message that meets a provider failure does not end the run. The message is claimed and `session/cancel` is
//! written, and the engine answers the prompt with the provider's error in place of `cancelled`. The user cancelled nothing, so the retry
//! ladder takes its ordinary step, and where it would send its resume the message goes out, in the same session. The message refills no
//! budget: where the ladder would end the run without the message, it ends it with the message. What the model wrote before the error does
//! (issue 1517). The near miss of the same order: the client reads
//! the error before it writes the cancel, so the message interrupts the retry.
//!
//! Whole runs with the rig of `i1493fix_late_hand_out.rs`. The engine is deaf to the cancel (`ignore_cancel`) and answers with `error`.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;
use crate::i1493fix_late_hand_out::{
    FIRST, OPUS_GLOBAL, Probe, Rig, SONNET, calls_of, cancels, count, message, models_per_prompt,
    notices, spec, until,
};

use agentd::BoxFuture;
use agentd::acp::Dir;
use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, DriverCtl, Hooks, StartupCtx, TurnVote};
use agentd::direct::messages::{FailReason, Mode, State};
use agentd::direct::retry::{RESUME_PROMPT, RESUME_PROMPT_INTERRUPTED};
use direct_messages_world::*;
use direct_support::{Answer, MODEL, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{
    DirectAttemptKind, DirectAttemptResult, DirectModelSpec, DirectOutcome, DirectSwitchKind,
    InstructAction,
};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::InvocationResponse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// The provider is down for a moment: the ladder retries it.
pub(crate) const DOWN: &str = r#"{"message": "Internal error: Service unavailable", "data": {"errorName": "ServiceUnavailableException", "isRetryable": true, "statusCode": 503}}"#;
/// The provider refuses the model: no try on this route can work.
pub(crate) const REFUSED: &str = r#"{"message": "Internal error: You don't have access to the model with the specified model ID.", "data": {"errorName": "AccessDeniedException", "isRetryable": false, "statusCode": 403}}"#;

/// The task: it works long enough for a message to be claimed and its cancel written, hears no cancel, and ends in `error`. `more` are
/// further members of the script.
pub(crate) fn failing(error: &str, more: &str) -> String {
    directive(&format!(
        r#"{{"work_ms": 3000, "ignore_cancel": true, "error": {error}{more}}}"#
    ))
}

pub(crate) struct Setup {
    prompt: String,
    pub(crate) retries: u32,
    pub(crate) pause: Duration,
    pub(crate) window: Option<u32>,
    pub(crate) failover: Vec<DirectModelSpec>,
    /// The first wait with every route down.
    pub(crate) failover_wait: Duration,
    engine: &'static str,
    disk_low_mb: Option<u64>,
    /// How long a prompt without a script works, in milliseconds; `None` is the engine's own default.
    work_ms: Option<&'static str>,
}

impl Setup {
    pub(crate) fn new(prompt: String) -> Self {
        Self {
            prompt,
            retries: 3,
            pause: Duration::from_millis(10),
            window: None,
            failover: Vec::new(),
            failover_wait: Duration::from_millis(100),
            engine: Opts::default().engine,
            disk_low_mb: None,
            work_ms: None,
        }
    }

    pub(crate) fn with_work_ms(mut self, ms: &'static str) -> Self {
        self.work_ms = Some(ms);
        self
    }

    pub(crate) async fn rig(self) -> Rig {
        let (retries, pause, disk_low_mb) = (self.retries, self.pause, self.disk_low_mb);
        let failover_wait = self.failover_wait;
        let work: Vec<_> = self
            .work_ms
            .map(|ms| ("FAKE_ACP_CLINE_WORK_MS", ms))
            .into_iter()
            .collect();
        Rig::with(
            Opts {
                engine: self.engine,
                prompt: self.prompt,
                engine_env: env(&work),
                edit_cfg: Some(Box::new(move |c: &mut Config| {
                    c.direct.provider_retries = retries;
                    c.direct.provider_retry_pause = pause;
                    c.direct.engine_stop_resumes = 1;
                    if let Some(mb) = disk_low_mb {
                        c.direct.disk_low_mb = mb;
                    }
                    c.direct.failover_wait = failover_wait;
                    // A try that runs as long as this cap ends an outage: longer than any prompt here.
                    c.direct.failover_wait_cap = Duration::from_secs(60);
                    c.direct.failover_probe = false;
                    c.direct.outage_notice = Duration::from_secs(1);
                    c.direct.input_margin = Duration::ZERO;
                    c.direct.input_min_window = Duration::from_secs(1);
                })),
                input_wait_s: self.window,
                failover: self.failover,
                timeout_s: 120,
                ..Opts::default()
            },
            quick(),
        )
        .await
    }
}

/// Hands `text` out as the `now` message `m1` while prompt `no` is open, and waits until the engine has read its cancel. The prompt is
/// still open then: the engine hears no cancel, and its answer is the provider's error.
pub(crate) async fn cut(r: &Rig, text: &str, no: usize) {
    until(
        "the prompt to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= no,
        || r.why(),
    )
    .await;
    let session = r.store.current_epoch().unwrap();
    r.store
        .accept(message("m1", text, Mode::Now, &session))
        .unwrap();
    r.hook.offer(r.store.handout());
    until(
        "the engine to read the cancel",
        30,
        || cancels(&r.engine_log()) == 1,
        || r.why(),
    )
    .await;
    assert_eq!(
        count(&r.engine_log(), "prompt-end"),
        no - 1,
        "TRIGGER PRESENT: the cancel came before the error: {}",
        r.why()
    );
}

async fn cut_run(r: &Rig, text: &str) -> InvocationResponse {
    let run: JoinHandle<InvocationResponse> = r.run(Vec::new(), Vec::new());
    cut(r, text, 1).await;
    run.await.unwrap()
}

/// The message went out as the second prompt of the one session, by an interrupt, and the user was told nothing.
fn went_out_second(r: &Rig, resp: &InvocationResponse, prompts: &[String]) {
    assert_eq!(
        r.d.prompts_received(),
        prompts,
        "the message goes out after the provider's error: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 2 }),
        "{}",
        r.why()
    );
    assert_eq!(notices(&r.d, "m1"), 0, "{:#?}", r.lines());
    assert_eq!(r.hook.stats().interrupts, 1, "{}", r.why());
    assert_eq!(calls_of(&r.store, "submitted m1 "), 1, "{}", r.why());
    let s = r.d.summary();
    assert!(s.fresh_sessions.is_empty(), "the same session: {s:?}");
}

// ---- the message goes out ------------------------------------------------------------------------------------------------------------

async fn goes_out_after_the_error(window: Option<u32>) {
    let prompt = failing(DOWN, "");
    let mut setup = Setup::new(prompt.clone());
    setup.window = window;
    let r = setup.rig().await;
    let resp = cut_run(&r, FIRST).await;
    went_out_second(&r, &resp, &[prompt, FIRST.to_string()]);
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    let tries: Vec<_> = s.attempts.iter().map(|a| (a.kind, a.result)).collect();
    assert_eq!(
        tries,
        [
            (
                DirectAttemptKind::Prompt,
                DirectAttemptResult::ProviderError
            ),
            (DirectAttemptKind::Instruction, DirectAttemptResult::Ok),
        ]
    );
    assert!(
        !r.d.events_of(EventType::TurnProgress)
            .iter()
            .any(|v| v["kind"] == "needs-input"),
        "nobody is asked: {}",
        r.why()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_goes_out_when_the_engine_answers_its_cancel_with_the_providers_error()
{
    goes_out_after_the_error(None).await;
}

/// The same in a run that can ask its user: it goes on and asks nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_goes_out_after_the_providers_error_in_a_run_with_an_answer_window() {
    goes_out_after_the_error(Some(30)).await;
}

/// The retry ladder stays in force for the message's prompt, and the failed try before it counts: with one resume the message's prompt is
/// that resume, so its own failure ends the run.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_takes_the_place_of_the_resume_and_refills_no_budget() {
    let failing_message = r#"Use the second fixture @fake{"fail_times": 9}"#;
    for (retries, resumes) in [(1, 0), (2, 1)] {
        let prompt = failing(DOWN, "");
        let mut setup = Setup::new(prompt.clone());
        setup.retries = retries;
        let r = setup.rig().await;
        let resp = cut_run(&r, failing_message).await;
        let mut want = vec![prompt, failing_message.to_string()];
        want.extend(vec![RESUME_PROMPT.to_string(); resumes]);
        went_out_second(&r, &resp, &want);
        let s = r.d.summary();
        if resumes == 0 {
            assert_eq!(s.outcome, DirectOutcome::StoppedProviderError);
        } else {
            // The resume carries no script of the engine, so it is answered.
            assert_eq!(s.outcome, DirectOutcome::ReportedDone);
        }
    }
}

/// A route the provider refuses is left as the ladder leaves it without a message, and the message goes out on the next route.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_goes_out_on_the_route_the_ladder_moves_to() {
    let prompt = failing(REFUSED, "");
    let mut setup = Setup::new(prompt.clone());
    setup.failover = vec![spec(OPUS_GLOBAL), spec(SONNET)];
    let r = setup.rig().await;
    let resp = cut_run(&r, FIRST).await;
    went_out_second(&r, &resp, &[prompt, FIRST.to_string()]);
    let s = r.d.summary();
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].to, OPUS_GLOBAL);
    assert_eq!(s.switches[0].kind, DirectSwitchKind::Route);
    assert_eq!(
        models_per_prompt(&r.engine_log())
            .last()
            .map(String::as_str),
        Some(OPUS_GLOBAL)
    );
}

/// A message that asks for a model goes out on it after the error, and the ladder of its prompt stands on that model.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_that_asks_for_a_model_is_retried_on_that_model() {
    let prompt = failing(DOWN, "");
    let on_sonnet = r#"Use the second fixture @fake{"fail_times": 1}"#;
    let mut setup = Setup::new(prompt.clone());
    setup.failover = vec![spec(OPUS_GLOBAL), spec(SONNET)];
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1,
        || r.why(),
    )
    .await;
    r.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: SONNET.into(),
    }]);
    cut(&r, on_sonnet, 1).await;
    let resp = run.await.unwrap();
    let want = [prompt, on_sonnet.to_string(), RESUME_PROMPT.to_string()];
    went_out_second(&r, &resp, &want);
    let s = r.d.summary();
    let models: Vec<_> = s.attempts[1..]
        .iter()
        .map(|a| a.model_id.as_deref())
        .collect();
    assert_eq!(models, [Some(SONNET), Some(SONNET)], "{:?}", s.attempts);
}

// ---- the near miss -------------------------------------------------------------------------------------------------------------------

/// The client has read the provider's error when the message's interrupt is asked: no cancel is written for that prompt. The interrupt is
/// not left standing: the message interrupts the retry once its prompt is open, and is not kept waiting for the whole try.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1493_an_interrupt_the_error_overtook_is_made_on_the_retry() {
    let prompt = directive(&format!(r#"{{"work_ms": 500, "error": {DOWN}}}"#));
    let r = Rig::with(
        Opts {
            prompt: prompt.clone(),
            // The retry's own prompt works long enough for the message to find it open.
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "3000")]),
            edit_cfg: cfg(),
            timeout_s: 120,
            ..Opts::default()
        },
        quick(),
    )
    .await;
    // The error is seen here after the client read it and before it acts on it: the prompt is still open for the module.
    let (store, hook, log) = (r.store.clone(), r.hook.clone(), r.d.log.clone());
    let once = AtomicBool::new(false);
    let at_error = Arc::new(Probe {
        wire: Some(Arc::new(move |w| {
            if w.dir != Dir::FromEngine
                || w.msg.get("error").is_none()
                || once.swap(true, Ordering::SeqCst)
            {
                return;
            }
            let session = store.current_epoch().unwrap();
            store
                .accept(message("m1", FIRST, Mode::Now, &session))
                .unwrap();
            hook.offer(store.handout());
            tokio::task::block_in_place(|| {
                let end = Instant::now() + Duration::from_secs(30);
                while Instant::now() < end
                    && !log
                        .lines()
                        .iter()
                        .any(|l| l.contains("interrupt for message m1"))
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
        })),
        ..Probe::default()
    });
    let resp = r.run(vec![at_error], Vec::new()).await.unwrap();
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("interrupt for message m1")),
        "TRIGGER PRESENT: the interrupt was asked before the client acted on the error: {}",
        r.why()
    );
    assert_eq!(
        r.d.prompts_received(),
        [prompt, RESUME_PROMPT.to_string(), FIRST.to_string()],
        "{resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        cancels(&r.engine_log()),
        1,
        "the message interrupts the retry: {}",
        r.why()
    );
    assert_eq!(r.hook.stats().interrupts, 1, "one interrupt is spent");
    assert_eq!(notices(&r.d, "m1"), 0, "{:#?}", r.lines());
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
}

// ---- the ends that stay --------------------------------------------------------------------------------------------------------------

/// The run ended at the error: no further prompt, and the message was not sent.
fn ended_unsent(r: &Rig, prompts: usize) {
    assert_eq!(r.d.prompts_received().len(), prompts, "{}", r.why());
    assert_eq!(calls_of(&r.store, "submitted m1 "), 0, "{}", r.why());
    assert_eq!(
        r.store.state("m1"),
        Some(State::Failed(FailReason::NotSent)),
        "{}",
        r.why()
    );
}

/// The user cancels the run between the message's cancel and the engine's error: the run ends at once.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_users_cancel_before_the_providers_error_ends_the_run_at_once() {
    let r = Setup::new(failing(DOWN, "")).rig().await;
    let run = r.run(Vec::new(), Vec::new());
    cut(&r, FIRST, 1).await;
    r.canceller.cancel();
    run.await.unwrap();
    ended_unsent(&r, 1);
    assert!(
        !r.lines()
            .iter()
            .any(|l| l.contains("provider failure: try 2")),
        "no retry follows the user's cancel: {:#?}",
        r.lines()
    );
}

/// The user cancels the run while the ladder waits before the message's prompt: it is the user's stop.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_users_cancel_in_the_wait_before_the_message_is_the_users_stop() {
    let mut setup = Setup::new(failing(DOWN, ""));
    setup.pause = Duration::from_secs(60);
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    cut(&r, FIRST, 1).await;
    until(
        "the ladder to wait, or the run to end",
        30,
        || {
            run.is_finished()
                || r.lines()
                    .iter()
                    .any(|l| l.contains("provider failure: try 2 of 4 follows"))
        },
        || r.why(),
    )
    .await;
    r.canceller.cancel();
    run.await.unwrap();
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{}", s.label);
    ended_unsent(&r, 1);
}

/// A failure no retry cures ends the run with its own words, whatever message waits.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_failure_no_retry_cures_still_ends_the_run_with_its_own_words() {
    let r = Setup::new(failing(REFUSED, "")).rig().await;
    cut_run(&r, FIRST).await;
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError);
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.contains("You don't have access to the model")),
        "{:?}",
        s.detail
    );
    ended_unsent(&r, 1);
}

/// Issue 1517: the engine writes a word in each prompt, and that word is an answer when a message cuts the prompt. So the one resume, which the
/// first failure took, is there again: the message goes out in its place. A model that wrote nothing:
/// `i1493_a_spent_budget_is_not_refilled_by_a_now_message` of `i1512_work_gives_the_retries_back.rs`.
#[tokio::test(flavor = "multi_thread")]
async fn i1517_a_message_that_cuts_a_writing_model_on_its_last_try_goes_out() {
    let mut setup = Setup::new(failing(DOWN, r#", "repeat": 1"#));
    setup.retries = 1;
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    cut(&r, FIRST, 2).await;
    run.await.unwrap();
    assert_eq!(r.d.prompts_received().len(), 3, "{}", r.why());
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
    assert_eq!(r.d.summary().outcome, DirectOutcome::ReportedDone);
}

/// The user cancels the run at the turn end after the error, while the modules are asked: the message's prompt is not sent, and it is the
/// user's stop.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_users_cancel_while_the_message_is_about_to_go_out_is_the_users_stop() {
    let r = Setup::new(failing(DOWN, "")).rig().await;
    let canceller = r.canceller.clone();
    let at_turn_end = Arc::new(Probe {
        turn_end: Some(Arc::new(move || {
            canceller.cancel();
            TurnVote::Done
        })),
        ..Probe::default()
    });
    let run = r.run(vec![at_turn_end], Vec::new());
    cut(&r, FIRST, 1).await;
    run.await.unwrap();
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{}", s.label);
    ended_unsent(&r, 1);
}

/// The engine's own stops have a budget too: the one resume went to the first stop, and the message's prompt gets no other one. A `next`
/// message rides that resume, so the script of the fake engine makes it fail.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_does_not_refill_the_resume_of_an_engines_own_stop() {
    let prompt = directive(r#"{"work_ms": 300, "stop": "cancelled"}"#);
    let mut setup = Setup::new(prompt.clone());
    setup.pause = Duration::from_secs(2);
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the ladder to wait after the engine's own stop",
        30,
        || {
            r.lines()
                .iter()
                .any(|l| l.contains("direct turn engine stop 1 of 1"))
        },
        || r.why(),
    )
    .await;
    let session = r.store.current_epoch().unwrap();
    let rides = format!(
        r#"Keep the red record @fake{{"work_ms": 3000, "ignore_cancel": true, "error": {DOWN}}}"#
    );
    r.store
        .accept(message("m0", &rides, Mode::Next, &session))
        .unwrap();
    r.hook.offer(r.store.handout());
    let stops = r#"Use the second fixture @fake{"stop": "cancelled"}"#;
    cut(&r, stops, 2).await;
    let resp = run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [
            prompt,
            format!("{RESUME_PROMPT_INTERRUPTED}\n\n{rides}"),
            stops.to_string()
        ],
        "the message goes out, and its own stop ends the run: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        r.d.summary().outcome,
        DirectOutcome::StoppedEngineCancelled,
        "{}",
        r.why()
    );
}

/// A message that asks for the model the run is on refills nothing either: the one resume of the route is the message's prompt, and after
/// its failure the ladder moves to the next route.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_that_asks_for_the_model_in_use_refills_no_budget() {
    let prompt = failing(DOWN, "");
    let same_model = r#"Use the second fixture @fake{"fail_times": 1}"#;
    let mut setup = Setup::new(prompt.clone());
    setup.retries = 1;
    setup.failover = vec![spec(OPUS_GLOBAL), spec(SONNET)];
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1,
        || r.why(),
    )
    .await;
    r.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: MODEL.into(),
    }]);
    cut(&r, same_model, 1).await;
    let resp = run.await.unwrap();
    let want = [prompt, same_model.to_string(), RESUME_PROMPT.to_string()];
    went_out_second(&r, &resp, &want);
    assert_eq!(
        models_per_prompt(&r.engine_log()),
        [MODEL, MODEL, OPUS_GLOBAL],
        "{}",
        r.why()
    );
}

/// A module of the test that interrupts the first prompt and sends nothing after it, as a brake of the goal loop does.
#[derive(Default)]
struct Brake {
    ctl: Mutex<Option<DriverCtl>>,
}

impl DirectHook for Brake {
    fn name(&self) -> &'static str {
        "i1493-brake"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        *self.ctl.lock().unwrap() = Some(ctx.env.ctl.clone());
        Box::pin(async { Ok(()) })
    }
}

/// A run of `r` with the brake before the message module, the place of the goal module.
fn braked(r: &Rig) -> (Arc<Brake>, JoinHandle<InvocationResponse>) {
    let brake = Arc::new(Brake::default());
    let deps = Deps {
        hooks: Some(Hooks::new(vec![
            brake.clone() as Arc<dyn DirectHook>,
            r.hook.clone() as Arc<dyn DirectHook>,
        ])),
        ..Deps::default()
    };
    let (app, req) = (r.d.app.clone(), r.d.req.clone());
    let run = tokio::spawn(async move { agentd::direct::run_with(&app, req, &deps).await });
    (brake, run)
}

/// An interrupt that is for no message changes nothing: the provider's error ends the run at once, with no wait of the ladder.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_an_interrupt_for_no_message_still_ends_the_run_at_the_providers_error() {
    let mut setup = Setup::new(failing(DOWN, ""));
    setup.pause = Duration::from_secs(60);
    let r = setup.rig().await;
    let (brake, run) = braked(&r);
    until(
        "the first prompt to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1,
        || r.why(),
    )
    .await;
    assert!(brake.ctl.lock().unwrap().as_ref().unwrap().interrupt());
    run.await.unwrap();
    assert_eq!(cancels(&r.engine_log()), 1, "{}", r.why());
    assert_eq!(r.d.prompts_received().len(), 1, "{}", r.why());
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedProviderError);
    assert!(
        !r.lines()
            .iter()
            .any(|l| l.contains("provider failure: try 2")),
        "no wait of the ladder: {:#?}",
        r.lines()
    );
}

/// A brake that is asked beside the message's interrupt of the same prompt is not held up by the ladder: the provider's error ends the
/// stage at once, as with the brake alone, whichever of the two came first.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_brake_beside_a_now_message_is_not_held_up_by_the_ladder() {
    for brake_first in [true, false] {
        let mut setup = Setup::new(failing(DOWN, ""));
        setup.pause = Duration::from_secs(20);
        let r = setup.rig().await;
        let (brake, run) = braked(&r);
        until(
            "the first prompt to be open",
            30,
            || count(&r.engine_log(), "prompt-open") >= 1,
            || r.why(),
        )
        .await;
        let ctl = brake.ctl.lock().unwrap().clone().unwrap();
        if brake_first {
            assert!(ctl.interrupt());
        }
        cut(&r, FIRST, 1).await;
        until(
            "the message's interrupt",
            30,
            || {
                r.lines()
                    .iter()
                    .any(|l| l.contains("interrupt for message m1"))
            },
            || r.why(),
        )
        .await;
        if !brake_first {
            assert!(ctl.interrupt());
        }
        run.await.unwrap();
        assert!(
            !r.lines()
                .iter()
                .any(|l| l.contains("provider failure: try 2")),
            "the ladder holds the brake up (brake first: {brake_first}): {:#?}",
            r.lines()
        );
        ended_unsent(&r, 1);
    }
}

/// The ladder has left the first route for the second when the message comes; the message asks for `model`. Its prompt fails once: the
/// models of all prompts of the run.
async fn models_after_a_request_on_the_second_route(model: &str) -> Vec<String> {
    let prompt = directive(&format!(
        r#"{{"work_ms": 2000, "ignore_cancel": true, "error": {DOWN}, "repeat": 3}}"#
    ));
    let mut setup = Setup::new(prompt);
    setup.retries = 2;
    setup.failover = vec![spec(OPUS_GLOBAL), spec(SONNET)];
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the prompt on the second route to be open",
        60,
        || count(&r.engine_log(), "prompt-open") >= 4,
        || r.why(),
    )
    .await;
    r.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: model.into(),
    }]);
    cut(&r, r#"Use the second fixture @fake{"fail_times": 1}"#, 4).await;
    run.await.unwrap();
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 5 }),
        "{}",
        r.why()
    );
    models_per_prompt(&r.engine_log())
}

/// The second route has one resume, which the message takes. Asking for that route's model makes it the preferred one and gives it no more.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_asking_for_the_route_the_ladder_moved_to_gives_it_no_more_resumes() {
    assert_eq!(
        models_after_a_request_on_the_second_route(OPUS_GLOBAL).await,
        [MODEL, MODEL, MODEL, OPUS_GLOBAL, OPUS_GLOBAL, SONNET]
    );
}

/// The first route's resumes are spent. A message that asks for it goes out on it, and its failure gets no resume there.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_asking_for_a_route_whose_resumes_are_spent_refills_none() {
    assert_eq!(
        models_after_a_request_on_the_second_route(MODEL).await,
        [MODEL, MODEL, MODEL, OPUS_GLOBAL, MODEL, SONNET]
    );
}

/// Every route was down and the run said so before the message came. The engine writes a word before the error that answers the cancel, which closes
/// that notice (issue 1517); the wait after that error raises a second one here, where one second is enough, and the answer to the message closes it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_answer_to_the_message_closes_the_notice_of_the_outage_before_it() {
    let prompt = directive(&format!(
        r#"{{"work_ms": 2000, "ignore_cancel": true, "error": {DOWN}, "repeat": 4}}"#
    ));
    let mut setup = Setup::new(prompt);
    setup.retries = 1;
    setup.failover = vec![spec(OPUS_GLOBAL)];
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt after the outage notice to be open",
        60,
        || count(&r.engine_log(), "prompt-open") >= 5,
        || r.why(),
    )
    .await;
    cut(&r, FIRST, 5).await;
    run.await.unwrap();
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 6 }),
        "{}",
        r.why()
    );
    let notices: Vec<_> =
        r.d.events_of(EventType::TurnProgress)
            .into_iter()
            .filter(|v| v["kind"] == "needs-input" || v["kind"] == "input-closed")
            .collect();
    let kinds: Vec<_> = notices
        .iter()
        .map(|v| v["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["needs-input", "input-closed", "needs-input", "input-closed"],
        "each notice is closed before the next one: {notices:?}"
    );
    for pair in notices.chunks(2) {
        assert_eq!(pair[0]["requestId"], pair[1]["requestId"], "{pair:?}");
        assert_eq!(pair[1]["text"], "A model route answered again.", "{pair:?}");
    }
    assert_ne!(notices[0]["requestId"], notices[2]["requestId"]);
}

/// An engine that says a content filter blocked the response with a stop reason of its own, not with an error: the ladder moves to the
/// vendor's next model, and the message goes out there.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_goes_out_after_a_content_filter_stop_of_the_engine() {
    let prompt = directive(r#"{"work_ms": 3000, "ignore_cancel": true, "stop": "refusal"}"#);
    let mut setup = Setup::new(prompt.clone());
    setup.engine = "opencode";
    setup.failover = vec![spec(SONNET)];
    let r = setup.rig().await;
    let resp = cut_run(&r, FIRST).await;
    went_out_second(&r, &resp, &[prompt, FIRST.to_string()]);
    let s = r.d.summary();
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].to, SONNET);
}

/// The error came because the session's disk is short: no prompt follows, the message's neither, and the run names the disk.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_full_disk_still_ends_the_run_and_no_message_goes_out() {
    let mut setup = Setup::new(failing(r#"{"message": "Internal error"}"#, ""));
    // Far above any real disk.
    setup.disk_low_mb = Some(agentd::direct::disk::MAX_MB);
    let r = setup.rig().await;
    cut_run(&r, FIRST).await;
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("direct turn disk full")),
        "{:#?}",
        r.lines()
    );
    ended_unsent(&r, 1);
}

/// A failure no retry cures in a run that can ask its user: the run asks, as with no message, and goes on with the answer. The message
/// is not lost: it interrupts the prompt of the answer.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_goes_out_after_the_answer_to_the_question_the_failure_raised() {
    let prompt = failing(REFUSED, "");
    let answer = r#"The access is there now, go on @fake{"work_ms": 3000}"#;
    let mut setup = Setup::new(prompt.clone());
    setup.window = Some(30);
    let r = setup.rig().await;
    r.d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(answer),
    );
    let resp = cut_run(&r, FIRST).await;
    assert_eq!(
        r.d.prompts_received(),
        [prompt, answer.to_string(), FIRST.to_string()],
        "{resp:?}\n{}",
        r.why()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
    assert_eq!(cancels(&r.engine_log()), 2, "{}", r.why());
    assert_eq!(notices(&r.d, "m1"), 0, "{:#?}", r.lines());
}

/// An interrupt of an earlier prompt does not count for a later one: the second `now` message of the run meets the provider's error in the
/// prompt of the first, and it goes out as well.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_second_now_message_of_the_run_goes_out_after_the_providers_error_too() {
    let prompt = directive(r#"{"work_ms": 30000}"#);
    let first = format!(
        r#"Start with the parser @fake{{"work_ms": 3000, "ignore_cancel": true, "error": {DOWN}}}"#
    );
    let r = Setup::new(prompt.clone()).rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1,
        || r.why(),
    )
    .await;
    let session = r.store.current_epoch().unwrap();
    for (id, text, open) in [("m0", first.as_str(), 2), ("m1", FIRST, 3)] {
        r.store
            .accept(message(id, text, Mode::Now, &session))
            .unwrap();
        r.hook.offer(r.store.handout());
        until(
            "the prompt of the message to be open, or the run to end",
            60,
            || run.is_finished() || count(&r.engine_log(), "prompt-open") >= open,
            || r.why(),
        )
        .await;
    }
    run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [prompt, first, FIRST.to_string()],
        "{}",
        r.why()
    );
    assert_eq!(cancels(&r.engine_log()), 2, "{}", r.why());
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
    assert_eq!(notices(&r.d, "m1"), 0, "{:#?}", r.lines());
}
