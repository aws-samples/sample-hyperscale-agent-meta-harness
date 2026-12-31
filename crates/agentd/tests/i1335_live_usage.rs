//! Issue 1335: the worker's plain heartbeat carries the open turn's usage so far (`HeartbeatRequest.usage`), so a long first turn shows its
//! tokens before it ends. The figure is the turn's final formula restricted to what is known so far: the driver's tally of the answered
//! prompts (else the engine's streamed figure) plus what the modules saw outside the answered prompts so far. It rides on every plain
//! heartbeat once the session has one, the same figure again when it did not change; never on the session's first heartbeat, never on the
//! notice of an end, and never with `AGENTD_LIVE_USAGE=off`. The flusher makes no other call for it: N beats are N heartbeats.
//! An engine that streams its session figure (`update._meta.harness.sessionUsage`) moves it on the beats after each model call: the base
//! sealed at the session's start plus that figure, when it is no lower in any count than the figure above (modules `session_whole`,
//! `session_collector` and `session_recorder`); the turn's final usage does not take it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{CfgEdit, Direct, Opts};
use harness_protocol::api::internal::HeartbeatRequest;
use harness_protocol::common::Usage;
use harness_protocol::runtime::TurnOutcome;
use std::time::Duration;

// ---- a whole turn: the real driver, collector and flusher against the fake engine ------------------------------------------------

/// What the step file holds while the engine holds its reply, and once it may write all of it (`FAKE_ACP_STEP_FILE`).
const HOLD: &str = "0\n";
const GO_ON: &str = "1000000\n";
/// The reply of `writes_files` up to its usage figure: two tool calls with their updates, the engine's words and the `usage_update`
/// (`inputTokens` 120, `outputTokens` 45). Its answer to the prompt, the seventh message, is held.
const UP_TO_THE_USAGE: &str = "6\n";
/// The streamed figure of `writes_files`.
const STREAMED: Usage = Usage {
    input_tokens: 120,
    output_tokens: 45,
    cache_read_input_tokens: 0,
    cache_write_input_tokens: 0,
};
/// The limit of a whole turn: the test ends every turn itself, so the limit only ends a turn of a product that never does.
const TURN_LIMIT_S: u32 = 300;

/// A run of `writes_files` whose engine holds its reply until the test lets it go.
async fn held_run(steps: &std::path::Path, edit_cfg: Option<CfgEdit>) -> Direct {
    std::fs::write(steps, HOLD).unwrap();
    Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        timeout_s: TURN_LIMIT_S,
        edit_cfg,
        ..Opts::default()
    })
    .await
}

/// Waits until `done` holds; the turn may not end first.
async fn until(d: &Direct, what: &str, mut done: impl FnMut() -> bool) {
    loop {
        let ended = std::fs::read_to_string(d.result_path()).ok();
        if done() {
            return;
        }
        if let Some(result) = ended {
            panic!("{what}: the turn ended first: {result}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Waits for `n` more plain heartbeats and returns how many had come before them.
async fn n_more_beats(d: &Direct, n: usize, what: &str) -> usize {
    let from = d.aws.heartbeats().len();
    until(d, what, || d.aws.heartbeats().len() >= from + n).await;
    from
}

/// The engine has its prompt and holds its reply; then the reply goes up to the usage figure, and the engine's log shows it.
async fn held_at_the_figure(d: &Direct, steps: &std::path::Path) -> Vec<HeartbeatRequest> {
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    until(d, "the engine got its prompt", || {
        !d.prompts_received().is_empty()
    })
    .await;
    n_more_beats(d, 3, "three beats before any figure").await;
    let before = d.aws.heartbeats();
    std::fs::write(steps, UP_TO_THE_USAGE).unwrap();
    until(d, "the engine wrote its usage figure", || {
        d.fake_engine_log().contains("usage_update")
    })
    .await;
    before
}

#[tokio::test(flavor = "multi_thread")]
async fn i1335_a_held_turn_sends_its_streamed_figure_on_every_beat_after_it_and_none_before() {
    let dir = common::scratch("i1335-live");
    let steps = dir.join("steps");
    let d = held_run(&steps, None).await;
    let before = held_at_the_figure(&d, &steps).await;
    // No figure yet: every plain heartbeat, the session's first among them, is the one of 1.89.0.
    assert!(
        before.iter().all(|h| h.usage.is_none()),
        "a heartbeat before the session had a figure carried one: {before:?}"
    );
    // Two beats for the collector to read the figure, then three more: each of those carries it, the same figure again.
    n_more_beats(&d, 2, "two beats after the engine's figure").await;
    let from = n_more_beats(&d, 3, "three beats with the figure").await;
    let after: Vec<HeartbeatRequest> = d.aws.heartbeats().into_iter().skip(from).collect();
    assert!(
        after.iter().all(|h| h.usage == Some(STREAMED)),
        "every beat after the figure carries the open turn's figure, unchanged: {after:?}"
    );
    std::fs::write(&steps, GO_ON).unwrap();
    let resp = d.wait_result().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    // No notice of an end was sent: nobody asked agentd to end.
    assert!(d.aws.ending_notices().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1335_with_the_switch_off_no_heartbeat_carries_the_member() {
    let dir = common::scratch("i1335-live-off");
    let steps = dir.join("steps");
    let off: CfgEdit = Box::new(|cfg| cfg.direct.live_usage = false);
    let d = held_run(&steps, Some(off)).await;
    held_at_the_figure(&d, &steps).await;
    n_more_beats(&d, 5, "five beats after the engine's figure").await;
    let all = d.aws.heartbeats();
    assert!(
        all.iter().all(|h| h.usage.is_none()),
        "AGENTD_LIVE_USAGE=off sends no member: {all:?}"
    );
    std::fs::write(&steps, GO_ON).unwrap();
    let resp = d.wait_result().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
}

#[test]
fn i1335_the_switch_is_on_unless_it_says_off() {
    use agentd::config::DirectConfig;
    assert!(DirectConfig::default().live_usage);
    let with = |v: &'static str| {
        DirectConfig::from_vars(&move |k| (k == "AGENTD_LIVE_USAGE").then(|| v.to_string()))
            .live_usage
    };
    assert!(!with("off"));
    assert!(!with(" off "));
    assert!(with("on"));
    assert!(with(""));
    assert!(with("0"), "only off switches it off");
}

#[test]
fn d1335pfix_the_switch_says_off_in_any_case() {
    use agentd::config::DirectConfig;
    let with = |v: &'static str| {
        DirectConfig::from_vars(&move |k| (k == "AGENTD_LIVE_USAGE").then(|| v.to_string()))
            .live_usage
    };
    assert!(
        !with("OFF"),
        "OFF switches it off, as other stage switches read any case"
    );
    assert!(!with(" Off "));
    assert!(with("offline"), "only the word off switches it off");
}

// ---- the flusher on the paused clock, with a recording sink ----------------------------------------------------------------------

mod flusher {
    use super::*;
    use agentd::BoxFuture;
    use agentd::events::{
        EventRecorder, EventSink, Flusher, TurnControls, seed_from_shard_tail, spawn_flusher_ending,
    };
    use agentd::logging::MemoryLog;
    use agentd::server::Ending;
    use harness_protocol::api::internal::{EventsBatchRequest, EventsBatchResponse};
    use std::sync::{Arc, Mutex};

    /// One call the flusher made of the sink.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Call {
        Events,
        Beat(HeartbeatRequest),
    }

    #[derive(Default)]
    pub struct Sink {
        pub calls: Mutex<Vec<Call>>,
    }

    impl Sink {
        pub fn beats(&self) -> Vec<HeartbeatRequest> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|c| match c {
                    Call::Beat(b) => Some(b.clone()),
                    Call::Events => None,
                })
                .collect()
        }
        pub fn count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    impl EventSink for Sink {
        fn post_events<'a>(
            &'a self,
            batch: EventsBatchRequest,
        ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
            self.calls.lock().unwrap().push(Call::Events);
            let n = u32::try_from(batch.events.len()).unwrap();
            Box::pin(async move {
                Ok(EventsBatchResponse {
                    accepted: n,
                    pending: Vec::new(),
                    reminted: Default::default(),
                })
            })
        }
        fn heartbeat<'a>(&'a self, req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
            self.calls.lock().unwrap().push(Call::Beat(req));
            Box::pin(async { Ok(()) })
        }
    }

    pub fn u(n: u64) -> Usage {
        Usage {
            input_tokens: n,
            output_tokens: 10 * n,
            cache_read_input_tokens: 100 * n,
            cache_write_input_tokens: 1000 * n,
        }
    }

    /// The flusher of session 4: events every hour (so no post comes between the beats), a heartbeat every 60 s.
    pub fn flushing(
        rec: &Arc<EventRecorder>,
        sink: &Arc<Sink>,
        ending: Option<Arc<Ending>>,
    ) -> Flusher {
        let (controls, _) = TurnControls::new();
        spawn_flusher_ending(
            rec.clone(),
            sink.clone(),
            Duration::from_secs(3_600),
            Duration::from_secs(60),
            4,
            MemoryLog::new(),
            controls,
            ending,
        )
    }

    #[test]
    fn i1335_the_figure_is_the_tally_of_the_answered_prompts_plus_what_the_modules_saw_outside_them()
     {
        let rec = EventRecorder::new("r1", "direct");
        // A recorder no source was given sends no figure, whatever it knows.
        rec.note_tally(Some(u(1)));
        assert_eq!(rec.live_usage(), None);
        let outside = Arc::new(Mutex::new(None::<Usage>));
        let o = outside.clone();
        rec.send_live_usage(Arc::new(move || *o.lock().unwrap()));
        assert_eq!(rec.live_usage(), Some(u(1)), "the tally alone");
        *outside.lock().unwrap() = Some(u(2));
        assert_eq!(
            rec.live_usage(),
            Some(u(3)),
            "the tally plus the outside sum"
        );
        // The tally wins over the streamed figure; without a tally the streamed figure counts.
        rec.note_streamed(u(50));
        assert_eq!(rec.live_usage(), Some(u(3)));
        rec.note_tally(None);
        assert_eq!(rec.live_usage(), Some(u(52)));
        // Nothing known: no figure.
        let empty = EventRecorder::new("r1", "direct");
        empty.send_live_usage(Arc::new(|| None));
        assert_eq!(empty.live_usage(), None);
        // The outside sum alone.
        let only = EventRecorder::new("r1", "direct");
        only.send_live_usage(Arc::new(|| Some(u(7))));
        assert_eq!(only.live_usage(), Some(u(7)));
    }

    #[tokio::test(start_paused = true)]
    async fn i1335_n_beats_are_n_heartbeats_with_the_figure_from_the_first_one_that_has_it_and_no_other_call()
     {
        let rec = EventRecorder::new("r1", "direct");
        let sink = Arc::new(Sink::default());
        rec.send_live_usage(Arc::new(|| None));
        let f = flushing(&rec, &sink, None);
        // The interval's first tick and the events timer's first tick come at once: one heartbeat and one post.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let at_start = sink.count();
        // Three beats with no figure, then three with one: six beats, six heartbeat calls, no other call.
        tokio::time::sleep(Duration::from_secs(3 * 60)).await;
        rec.note_tally(Some(u(4)));
        tokio::time::sleep(Duration::from_secs(3 * 60)).await;
        let calls: Vec<Call> = sink.calls.lock().unwrap()[at_start..].to_vec();
        assert_eq!(calls.len(), 6, "{calls:?}");
        let usage: Vec<Option<Usage>> = calls
            .iter()
            .map(|c| match c {
                Call::Beat(b) => b.usage,
                Call::Events => panic!("a post between the beats: {calls:?}"),
            })
            .collect();
        assert_eq!(
            usage,
            [None, None, None, Some(u(4)), Some(u(4)), Some(u(4))]
        );
        assert!(
            sink.beats()
                .iter()
                .all(|b| b.turn == 4 && b.ending.is_none())
        );
        f.stop().await;
    }

    /// Issue 894: a session that is lost sends no turn-complete, so its tokens by model come from its heartbeats.
    #[tokio::test(start_paused = true)]
    async fn i894_a_beat_with_the_figure_carries_the_tokens_by_model() {
        let sums = |b: &HeartbeatRequest| serde_json::to_value(b).unwrap()["usageByModel"].clone();
        for live in [true, false] {
            let rec = EventRecorder::new("r1", "direct");
            let sink = Arc::new(Sink::default());
            if live {
                rec.send_live_usage(Arc::new(|| None));
            }
            let f = flushing(&rec, &sink, None);
            tokio::time::sleep(Duration::from_millis(1)).await;
            rec.note_session_usage(1, u(1));
            tokio::time::sleep(Duration::from_secs(60)).await;
            let beats = sink.beats();
            assert_eq!(sums(&beats[0]), serde_json::Value::Null);
            let want = serde_json::json!([{"modelId": "", "size": "short", "usage": u(1)}]);
            let want = if live { want } else { serde_json::Value::Null };
            assert_eq!(sums(beats.last().unwrap()), want, "live {live}");
            f.stop().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn i1335_the_first_heartbeat_and_the_notice_of_an_end_never_carry_the_figure() {
        let rec = EventRecorder::new("r1", "direct");
        let sink = Arc::new(Sink::default());
        rec.send_live_usage(Arc::new(|| Some(u(9))));
        rec.note_tally(Some(u(1)));
        seed_from_shard_tail(
            &rec,
            sink.as_ref(),
            4,
            Duration::from_secs(5),
            &*MemoryLog::new(),
        )
        .await;
        assert_eq!(sink.beats().len(), 1);
        assert_eq!(sink.beats()[0].usage, None, "the session's first heartbeat");
        let ending = Arc::new(Ending::default());
        let _watch = ending.watch();
        let f = flushing(&rec, &sink, Some(ending.clone()));
        tokio::time::sleep(Duration::from_millis(1)).await;
        ending.ask();
        tokio::time::sleep(Duration::from_secs(150)).await;
        let beats = sink.beats();
        let notices: Vec<&HeartbeatRequest> =
            beats.iter().filter(|b| b.ending == Some(true)).collect();
        assert_eq!(notices.len(), 1, "{beats:?}");
        assert_eq!(notices[0].usage, None, "the notice of an end");
        // Every plain beat of the flusher carries the figure: the tally and the outside sum.
        let plain: Vec<&HeartbeatRequest> =
            beats[1..].iter().filter(|b| b.ending.is_none()).collect();
        assert!(plain.len() >= 2, "{beats:?}");
        assert!(plain.iter().all(|b| b.usage == Some(u(10))), "{beats:?}");
        f.stop().await;
    }
}

// ---- the modules' part: what they hold, no read of the rounds log ---------------------------------------------------------------

mod outside {
    use super::*;
    use agentd::direct::Deps;
    use agentd::direct::goal::GoalHook;
    use agentd::direct::goal::settings::GoalSettings;
    use agentd::direct::hooks::{DirectHook, Event, Hooks};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    fn u(n: u64) -> Usage {
        super::flusher::u(n)
    }

    struct Saw(Option<Usage>);
    impl DirectHook for Saw {
        fn name(&self) -> &'static str {
            "saw"
        }
        fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
            self.0
        }
    }
    struct Panics;
    impl DirectHook for Panics {
        fn name(&self) -> &'static str {
            "panics"
        }
        fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
            panic!("a module that breaks adds nothing")
        }
    }

    #[test]
    fn i1335_the_seam_adds_up_what_the_modules_hold_and_a_module_that_panics_adds_nothing() {
        assert_eq!(Hooks::none().usage_outside_prompts_so_far(), None);
        let hooks = Hooks::new(vec![
            Arc::new(Saw(Some(u(1)))) as Arc<dyn DirectHook>,
            Arc::new(Panics),
            Arc::new(Saw(None)),
            Arc::new(Saw(Some(u(2)))),
        ]);
        assert_eq!(hooks.usage_outside_prompts_so_far(), Some(u(3)));
        assert_eq!(hooks.usage_outside_prompts_so_far(), Some(u(3)));
        // The end's own sum is another question: a module that answers only the live one adds nothing to it.
        assert_eq!(hooks.usage_outside_prompts(), None);
    }

    fn settings() -> GoalSettings {
        let m: BTreeMap<String, String> = [
            (
                "AGENTD_GOAL_PLUGIN_DIR",
                common::plugin_folder().display().to_string(),
            ),
            ("AGENTD_GOAL_POLL_MS", "20".to_string()),
            ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
            ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
            ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
            ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
            ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
            ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
            ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
            ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        GoalSettings::from_lookup(&|k| m.get(k).cloned())
    }

    /// At the answer of the run's last prompt it asks the goal module for its part, appends an end line with counts to the rounds log, and
    /// asks again: an answer that read the log would hold the new run.
    struct AppendsAnEnd {
        goal: Arc<GoalHook>,
        rounds: PathBuf,
        seen: Mutex<Option<(Option<Usage>, Option<Usage>)>>,
    }
    impl DirectHook for AppendsAnEnd {
        fn name(&self) -> &'static str {
            "appends-an-end"
        }
        fn on_event(&self, event: &Event<'_>) {
            if let Event::PromptReplied(r) = event
                && r.no == 3
                && self.seen.lock().unwrap().is_none()
            {
                let before = self.goal.usage_outside_prompts_so_far();
                let line = "{\"ev\":\"end\",\"n\":9,\"t\":9000000000000,\"status\":\"completed\",\"inputTokens\":1207,\"outputTokens\":77,\"cacheReadTokens\":1000,\"cacheWriteTokens\":200}\n";
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&self.rounds)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()))
                    .unwrap();
                let after = self.goal.usage_outside_prompts_so_far();
                *self.seen.lock().unwrap() = Some((before, after));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335_the_goal_module_answers_what_its_looks_read_and_reads_no_rounds_log() {
        let d = Direct::start(Opts {
            scenario: "goal_usage_failed_prompt",
            timeout_s: 900,
            edit_cfg: Some(Box::new(|cfg| {
                cfg.direct.provider_retries = 1;
                cfg.direct.review_round = true;
                cfg.direct.review_guard = Duration::from_secs(60);
            })),
            ..Opts::default()
        })
        .await;
        let goal = GoalHook::for_engine("cline", settings())
            .expect("the plugin folder is in the repository");
        let at = Arc::new(AppendsAnEnd {
            goal: goal.clone(),
            rounds: d
                .agent_data()
                .join("data/plugins/harness-rounds/rounds.jsonl"),
            seen: Mutex::new(None),
        });
        let deps = Deps {
            hooks: Some(Hooks::new(vec![
                goal.clone() as Arc<dyn DirectHook>,
                at.clone(),
            ])),
            ..Deps::default()
        };
        let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
        let seen = *at.seen.lock().unwrap();
        let Some((before, after)) = seen else {
            panic!(
                "TRIGGER PRESENT is not shown: the answer of prompt 3 was not seen: {:?}",
                d.prompts_received()
            );
        };
        // The looks of the run read the failed first try and the round of the engine's own: the module holds a figure.
        assert!(
            before.is_some(),
            "the goal module held no figure at the last answer"
        );
        assert_eq!(
            before, after,
            "the live answer read the end line the test appended"
        );
        // The end's read takes the appended run: the run's usage is more than the live answer held.
        let end = d.summary().usage.unwrap();
        assert!(
            end.output_tokens >= after.unwrap().output_tokens + 77,
            "{end:?} {after:?}"
        );
    }
}

// ---- what a finished turn leaves behind: nothing of its modules ------------------------------------------------------------------

mod drops {
    use super::*;
    use agentd::BoxFuture;
    use agentd::direct::Deps;
    use agentd::direct::hooks::{DirectHook, Hooks, StartupCtx};
    use agentd::events::EventRecorder;
    use std::sync::{Arc, OnceLock, Weak};

    /// A module that keeps the turn's recorder from its startup on, as the transcript, messages and report modules do.
    struct HoldsTheRecorder {
        rec: OnceLock<Arc<EventRecorder>>,
        seen: Arc<OnceLock<Weak<EventRecorder>>>,
    }
    impl DirectHook for HoldsTheRecorder {
        fn name(&self) -> &'static str {
            "holds-the-recorder"
        }
        fn on_startup<'a, 'b: 'a>(
            &'a self,
            ctx: &'a mut StartupCtx<'b>,
        ) -> BoxFuture<'a, Result<(), String>> {
            let rec = ctx.env.rec.clone();
            let _ = self.seen.set(Arc::downgrade(&rec));
            let _ = self.rec.set(rec);
            Box::pin(async { Ok(()) })
        }
    }

    /// Waits up to 5 s for `gone`: a task a turn aborts lets go of what it holds when the runtime next polls it.
    async fn within_5_s(mut gone: impl FnMut() -> bool) -> bool {
        let until = tokio::time::Instant::now() + Duration::from_secs(5);
        while !gone() {
            if tokio::time::Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        true
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn d1335pfix_a_finished_turn_drops_a_module_that_holds_the_recorder() {
        let d = Direct::start(Opts::default()).await;
        assert!(d.app.cfg.direct.live_usage, "the switch is on by default");
        let seen = Arc::new(OnceLock::new());
        let module = Arc::new(HoldsTheRecorder {
            rec: OnceLock::new(),
            seen: seen.clone(),
        });
        let module_left = Arc::downgrade(&module);
        let deps = Deps {
            hooks: Some(Hooks::new(vec![module as Arc<dyn DirectHook>])),
            ..Deps::default()
        };
        let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        drop(deps);
        let rec = seen.get().expect("the module was started").clone();
        assert!(
            within_5_s(|| module_left.strong_count() == 0).await,
            "the turn's module outlived the turn: {} holders left",
            module_left.strong_count()
        );
        assert!(
            within_5_s(|| rec.strong_count() == 0).await,
            "the turn's recorder outlived the turn: {} holders left",
            rec.strong_count()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn d1335pfix_no_module_or_task_of_a_finished_turn_holds_the_session_credentials() {
        // The product's own modules: the transcript module's keeper task reads the credentials every minute while it lives, which can
        // refresh them through the internal API. Once the turn has ended, nothing of it holds the store any longer.
        let d = Direct::start(Opts::default()).await;
        let owners = Arc::strong_count(&d.app.creds);
        let resp = agentd::direct::run_with(&d.app, d.req.clone(), &Deps::default()).await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        assert!(
            d.aws.keys().iter().any(|k| k.contains("/transcript/")),
            "the transcript module ran: {:?}",
            d.aws.keys()
        );
        assert!(
            within_5_s(|| Arc::strong_count(&d.app.creds) == owners).await,
            "a module or task of the finished turn still holds the session credentials: {} holders, {owners} before the turn",
            Arc::strong_count(&d.app.creds)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn d1335pfix_the_message_modules_worker_ends_with_the_turn() {
        // The message module calls the control plane from a worker task; once the turn has let the module go, the worker ends and lets
        // go of the store, which holds the session credentials.
        use agentd::direct::hooks::HookEnv;
        use agentd::events::TurnControls;
        let d = Direct::start(Opts::default()).await;
        let owners = Arc::strong_count(&d.app.creds);
        let rec = EventRecorder::new(&d.req.run_id, "direct");
        let (controls, _) = TurnControls::new();
        let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
        let module =
            agentd::direct::messages::hook(&env).expect("the message module is on by default");
        drop(env);
        let deps = Deps {
            hooks: Some(Hooks::new(vec![module])),
            ..Deps::default()
        };
        let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        drop(deps);
        assert!(
            within_5_s(|| Arc::strong_count(&d.app.creds) == owners).await,
            "the message module's tasks outlived the turn: {} holders of the session credentials, {owners} before the turn",
            Arc::strong_count(&d.app.creds)
        );
    }

    /// A module that keeps the turn's recorder in a slot the test also reads after the turn.
    struct KeepsTheRecorder(Arc<OnceLock<Arc<EventRecorder>>>);
    impl DirectHook for KeepsTheRecorder {
        fn name(&self) -> &'static str {
            "keeps-the-recorder"
        }
        fn on_startup<'a, 'b: 'a>(
            &'a self,
            ctx: &'a mut StartupCtx<'b>,
        ) -> BoxFuture<'a, Result<(), String>> {
            let _ = self.0.set(ctx.env.rec.clone());
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn d1335pfix_a_finished_turn_leaves_its_recorder_without_a_live_source() {
        // The engine of `writes_files` streams a usage figure, so the recorder knows one; once the turn has ended the recorder has let
        // its source go and answers no figure, as a recorder never told.
        let d = Direct::start(Opts::default()).await;
        assert!(d.app.cfg.direct.live_usage, "the switch is on by default");
        let slot = Arc::new(OnceLock::new());
        let deps = Deps {
            hooks: Some(Hooks::new(vec![
                Arc::new(KeepsTheRecorder(slot.clone())) as Arc<dyn DirectHook>
            ])),
            ..Deps::default()
        };
        let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        assert!(
            d.aws.heartbeats().iter().any(|h| h.usage.is_some()) || d.summary().usage.is_some(),
            "the turn knew a figure"
        );
        let rec = slot.get().expect("the module was started");
        assert_eq!(
            rec.live_usage(),
            None,
            "the recorder of a finished turn still has its live source"
        );
    }

    #[test]
    fn d1335pfix_the_live_source_of_a_hook_set_does_not_keep_its_modules() {
        use super::flusher::u;
        let module = Arc::new(SawOutside(u(2)));
        let module_left = Arc::downgrade(&module);
        let hooks = Hooks::new(vec![module as Arc<dyn DirectHook>]);
        let source = hooks.live_outside();
        assert_eq!(source(), Some(u(2)), "the source reads the modules");
        drop(hooks);
        assert_eq!(
            module_left.strong_count(),
            0,
            "the live source kept the modules alive"
        );
        assert_eq!(source(), None, "a source of dropped modules adds nothing");
    }

    /// A module that saw `0` outside the answered prompts.
    struct SawOutside(Usage);
    impl DirectHook for SawOutside {
        fn name(&self) -> &'static str {
            "saw-outside"
        }
        fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
            Some(self.0)
        }
    }

    #[test]
    fn d1335pfix_a_source_of_dropped_modules_adds_nothing_and_a_stopped_source_is_let_go() {
        use super::flusher::u;
        let rec = EventRecorder::new("r1", "direct");
        rec.note_tally(Some(u(1)));
        // The source holds the modules weakly: while they live it adds their part; once they are gone it adds nothing.
        let module = Arc::new(SawOutside(u(2)));
        let module_left = Arc::downgrade(&module);
        let hooks = Hooks::new(vec![module as Arc<dyn DirectHook>]);
        let weak = hooks.downgrade();
        rec.send_live_usage(Arc::new(move || {
            weak.upgrade()
                .and_then(|h| h.usage_outside_prompts_so_far())
        }));
        assert_eq!(rec.live_usage(), Some(u(3)));
        drop(hooks);
        assert_eq!(module_left.strong_count(), 0, "the source kept the modules");
        assert_eq!(rec.live_usage(), Some(u(1)), "a dead source adds nothing");
        // A stopped source is let go and the recorder answers no figure, as one never told.
        let probe = Arc::new(());
        let held = probe.clone();
        rec.send_live_usage(Arc::new(move || {
            let _ = &held;
            None
        }));
        assert_eq!(Arc::strong_count(&probe), 2);
        rec.stop_live_usage();
        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "the stopped source is dropped"
        );
        assert_eq!(rec.live_usage(), None);
    }
}

// ---- the engine's session figure (`update._meta.harness.sessionUsage`): whole turns against the fake engine -------------------------

/// Issue 1335: an engine that reports each model call streams what the ACP session spent so far under `_meta.harness.sessionUsage`. The
/// beats after such an update carry it; the turn's usage at its end (`summary.json`, `turn-complete`) is what it was before the member.
mod session_whole {
    use super::*;
    use agentd::config::Config;

    /// The two session figures `session_usage_streams` and `session_usage_no_answer_usage` stream, in order.
    pub const FIRST: Usage = Usage {
        input_tokens: 1200,
        output_tokens: 340,
        cache_read_input_tokens: 56000,
        cache_write_input_tokens: 7800,
    };
    pub const SECOND: Usage = Usage {
        input_tokens: 2500,
        output_tokens: 610,
        cache_read_input_tokens: 118000,
        cache_write_input_tokens: 9100,
    };
    /// What the answer of `session_usage_streams` reports, deliberately unlike either session figure.
    const ANSWERED: Usage = Usage {
        input_tokens: 900,
        output_tokens: 70,
        cache_read_input_tokens: 40000,
        cache_write_input_tokens: 5000,
    };
    /// The session figure of `session_usage_fresh`, the scenario of the restarted engine's fresh session.
    const FRESH_FIGURE: Usage = Usage {
        input_tokens: 300,
        output_tokens: 45,
        cache_read_input_tokens: 9000,
        cache_write_input_tokens: 1200,
    };
    /// What the answer of `session_usage_fresh` reports.
    const FRESH_ANSWERED: Usage = Usage {
        input_tokens: 350,
        output_tokens: 90,
        cache_read_input_tokens: 0,
        cache_write_input_tokens: 0,
    };

    /// A run of `scenario` whose engine holds its reply until the test lets it go.
    async fn held(
        steps: &std::path::Path,
        scenario: &'static str,
        mut engine_env: Vec<(&'static str, String)>,
        edit_cfg: Option<CfgEdit>,
    ) -> Direct {
        std::fs::write(steps, HOLD).unwrap();
        engine_env.push(("FAKE_ACP_STEP_FILE", steps.display().to_string()));
        Direct::start(Opts {
            scenario,
            engine_env,
            timeout_s: TURN_LIMIT_S,
            edit_cfg,
            ..Opts::default()
        })
        .await
    }

    /// The session figures the fake engine has written so far, over every process of the run.
    fn figures_written(d: &Direct) -> usize {
        d.fake_engine_log()
            .lines()
            .filter(|l| l.starts_with("out ") && l.contains("sessionUsage"))
            .count()
    }

    /// The figures of the next three beats after `from` beats.
    fn usage_from(d: &Direct, from: usize) -> Vec<Option<Usage>> {
        d.aws
            .heartbeats()
            .into_iter()
            .skip(from)
            .map(|h| h.usage)
            .collect()
    }

    /// Lets the engine write up to its `step`-th message, waits until it wrote its `figures`-th session figure, gives the collector two
    /// beats to read it and returns the figures of the three beats after those.
    async fn beats_after(
        d: &Direct,
        steps: &std::path::Path,
        step: u32,
        figures: usize,
    ) -> Vec<Option<Usage>> {
        std::fs::write(steps, format!("{step}\n")).unwrap();
        until(d, "the engine wrote its session figure", || {
            figures_written(d) >= figures
        })
        .await;
        n_more_beats(d, 2, "two beats after the engine's session figure").await;
        let from = n_more_beats(d, 3, "three beats with the session figure").await;
        usage_from(d, from)
    }

    /// The prompt is with the engine, which holds its reply; the figures of three beats before any message of the reply.
    async fn prompted(d: &Direct) -> Vec<Option<Usage>> {
        let (code, text) = d.post().await;
        assert_eq!(code, 200, "{text}");
        until(d, "the engine got its prompt", || {
            !d.prompts_received().is_empty()
        })
        .await;
        let from = n_more_beats(d, 3, "three beats before any figure").await;
        usage_from(d, from)
    }

    /// The usage of the turn's end: `summary.json` and the `turn-complete` request.
    fn end_usage(d: &Direct) -> (Option<Usage>, Option<Usage>) {
        let complete = d.aws.complete();
        assert_eq!(complete.len(), 1, "one turn-complete: {complete:?}");
        (d.summary().usage, complete[0].usage)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335_a_held_turn_sends_each_session_figure_on_the_beats_after_it_and_none_before() {
        let dir = common::scratch("i1335-session");
        let steps = dir.join("steps");
        let d = held(&steps, "session_usage_streams", Vec::new(), None).await;
        let before = prompted(&d).await;
        // The reply's messages: two of the edit (1, 2), the first figure (3), words (4), the second figure (5), the answer (6).
        std::fs::write(&steps, "2\n").unwrap();
        until(&d, "the engine wrote the edit", || {
            d.fake_engine_log().contains("tool_call_update")
        })
        .await;
        n_more_beats(&d, 2, "two beats after the edit").await;
        let from = n_more_beats(&d, 3, "three beats after the edit").await;
        let after_the_edit = usage_from(&d, from);
        let first = beats_after(&d, &steps, 3, 1).await;
        let second = beats_after(&d, &steps, 5, 2).await;
        std::fs::write(&steps, GO_ON).unwrap();
        let resp = d.wait_result().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        // The turn's own usage is the answer's, as before the member: the session figures reach no part of it.
        assert_eq!(end_usage(&d), (Some(ANSWERED), Some(ANSWERED)));
        assert!(
            before.iter().chain(&after_the_edit).all(Option::is_none),
            "a beat before the engine's first session figure carried a figure: {before:?} {after_the_edit:?}"
        );
        assert_eq!(
            first,
            [Some(FIRST); 3],
            "the beats after the first session figure"
        );
        assert_eq!(
            second,
            [Some(SECOND); 3],
            "the beats after the second session figure"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335_an_answer_that_reports_no_usage_leaves_the_turns_usage_none_though_the_beats_carried_the_session_figure()
     {
        let dir = common::scratch("i1335-session-none");
        let steps = dir.join("steps");
        let d = held(&steps, "session_usage_no_answer_usage", Vec::new(), None).await;
        prompted(&d).await;
        let second = beats_after(&d, &steps, 5, 2).await;
        std::fs::write(&steps, GO_ON).unwrap();
        let resp = d.wait_result().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        assert_eq!(
            end_usage(&d),
            (None, None),
            "the session figure became the turn's usage"
        );
        assert_eq!(second, [Some(SECOND); 3]);
    }

    /// The restart of `crates/agentd/tests/direct_input_auto.rs`: the engine dies once and the harness starts a fresh session itself.
    fn restarts() -> Option<CfgEdit> {
        Some(Box::new(|c: &mut Config| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = Duration::from_millis(10);
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335_after_a_fresh_session_the_beats_carry_the_sealed_figure_plus_the_new_sessions_own()
     {
        let dir = common::scratch("i1335-session-fresh");
        let steps = dir.join("steps");
        let d = held(
            &steps,
            "session_usage_dies_then_fresh",
            vec![
                ("FAKE_ACP_DIE_ON_PROMPT", "3".to_string()),
                (
                    "FAKE_ACP_RESTART_SCENARIO",
                    "session_usage_fresh".to_string(),
                ),
            ],
            restarts(),
        )
        .await;
        prompted(&d).await;
        // The first process: a read (1) and its session figure (2); its words (3) wait, and after them it dies with the prompt open.
        let old = beats_after(&d, &steps, 2, 1).await;
        // Step 3 lets the first process write its words and die. The restarted process counts its messages from 1 again (the step file
        // counts per process): two of the edit (1, 2) and its own session figure (3); its words (4) and its answer wait.
        let new = beats_after(&d, &steps, 3, 2).await;
        std::fs::write(&steps, GO_ON).unwrap();
        let resp = d.wait_result().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        let fresh = d.aws.progress("new-session");
        assert_eq!(fresh.len(), 1, "one fresh session: {fresh:?}");
        // The turn's usage is the answered prompt's, as before the member.
        assert_eq!(end_usage(&d), (Some(FRESH_ANSWERED), Some(FRESH_ANSWERED)));
        assert_eq!(old, [Some(FIRST); 3], "the first session's figure");
        let sum = Usage {
            input_tokens: FIRST.input_tokens + FRESH_FIGURE.input_tokens,
            output_tokens: FIRST.output_tokens + FRESH_FIGURE.output_tokens,
            cache_read_input_tokens: FIRST.cache_read_input_tokens
                + FRESH_FIGURE.cache_read_input_tokens,
            cache_write_input_tokens: FIRST.cache_write_input_tokens
                + FRESH_FIGURE.cache_write_input_tokens,
        };
        assert_eq!(
            new,
            [Some(sum); 3],
            "the sealed figure of the first session plus the fresh session's own"
        );
    }

    /// The lines of the fake engine's log that wrote the session figure of `session_usage_fresh` (its cache read count is its own).
    fn fresh_figures_written(d: &Direct) -> usize {
        d.fake_engine_log()
            .lines()
            .filter(|l| {
                l.starts_with("out ")
                    && l.contains("sessionUsage")
                    && l.contains("\"cachedReadTokens\":9000")
            })
            .count()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335fix_after_a_restart_that_loaded_the_session_the_beats_carry_the_sealed_figure_plus_the_loaded_sessions_own()
     {
        let dir = common::scratch("i1335fix-session-loaded");
        let steps = dir.join("steps");
        let d = held(
            &steps,
            "session_usage_dies_then_fresh",
            vec![
                ("FAKE_ACP_DIE_ON_PROMPT", "3".to_string()),
                (
                    "FAKE_ACP_RESTART_SCENARIO",
                    "session_usage_fresh".to_string(),
                ),
                ("FAKE_ACP_LOAD_SESSION", "serve".to_string()),
            ],
            restarts(),
        )
        .await;
        prompted(&d).await;
        // The first process: a read (1) and its session figure (2); its words (3) wait, and after them it dies with the prompt open.
        let old = beats_after(&d, &steps, 2, 1).await;
        // Step 3 lets the first process write its words and die. The restarted process offers `loadSession` and loads the session (its
        // replay is the old conversation and no step); its reply to the resume counts its messages from 1: two of the edit (1, 2) and the
        // loaded session's own figure, counted from 0 in the new process (3); its words (4) and its answer wait.
        std::fs::write(&steps, "3\n").unwrap();
        until(&d, "the loaded session wrote its own figure", || {
            fresh_figures_written(&d) >= 1
        })
        .await;
        n_more_beats(&d, 2, "two beats after the loaded session's figure").await;
        let from = n_more_beats(&d, 3, "three beats with the loaded session's figure").await;
        let loaded = usage_from(&d, from);
        std::fs::write(&steps, GO_ON).unwrap();
        let resp = d.wait_result().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
        let sessions = d.engine_sessions();
        assert!(
            sessions
                .iter()
                .any(|l| l == "load-session fake-session-0001 generation=1"),
            "the restarted engine did not load the session: {sessions:?}"
        );
        assert!(
            d.aws.progress("new-session").is_empty(),
            "a load is no fresh session"
        );
        // The turn's usage is the answered prompt's, as before the member.
        assert_eq!(end_usage(&d), (Some(FRESH_ANSWERED), Some(FRESH_ANSWERED)));
        assert_eq!(old, [Some(FIRST); 3], "the first session's figure");
        let sum = Usage {
            input_tokens: FIRST.input_tokens + FRESH_FIGURE.input_tokens,
            output_tokens: FIRST.output_tokens + FRESH_FIGURE.output_tokens,
            cache_read_input_tokens: FIRST.cache_read_input_tokens
                + FRESH_FIGURE.cache_read_input_tokens,
            cache_write_input_tokens: FIRST.cache_write_input_tokens
                + FRESH_FIGURE.cache_write_input_tokens,
        };
        assert_eq!(
            loaded,
            [Some(sum); 3],
            "the figure sealed before the load plus the loaded session's own"
        );
    }
}
// ---- the engine's session figure: the collector ---------------------------------------------------------------------------------

mod session_collector {
    use super::session_whole::{FIRST, SECOND};
    use super::*;
    use agentd::acp::AcpHandler;
    use agentd::direct::collector::DirectCollector;
    use agentd::events::EventRecorder;
    use serde_json::{Value, json};
    use std::sync::Arc;

    pub fn counts(u: Usage) -> Value {
        json!({
            "inputTokens": u.input_tokens,
            "outputTokens": u.output_tokens,
            "cachedReadTokens": u.cache_read_input_tokens,
            "cachedWriteTokens": u.cache_write_input_tokens,
        })
    }

    /// What an engine sends on a model call of the session: `usage_update` with the session figure under `_meta.harness`.
    pub fn session_update(u: Usage) -> Value {
        json!({
            "sessionId": "s-1",
            "update": {"sessionUpdate": "usage_update", "_meta": {"harness": {"sessionUsage": counts(u)}}},
        })
    }

    fn plain(input: u64, output: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_input_tokens: 0,
            cache_write_input_tokens: 0,
        }
    }

    #[test]
    fn i1335_the_collector_keeps_its_own_usage_and_hands_the_session_figure_to_the_heartbeats() {
        let rec = EventRecorder::new("r1", "direct");
        rec.send_live_usage(Arc::new(|| None));
        let mut collector = DirectCollector::new(rec.clone());
        // A streamed `usage` member: the collector's usage and the heartbeats' figure, as before.
        collector.on_notification(
            "session/update",
            &json!({"sessionId": "s-1", "update": {"sessionUpdate": "usage_update", "usage": {"inputTokens": 120, "outputTokens": 45}}}),
        );
        assert_eq!(collector.usage(), Some(plain(120, 45)));
        assert_eq!(rec.live_usage(), Some(plain(120, 45)));
        // A session figure, deliberately unlike the streamed one: the collector's usage does not move.
        collector.on_notification("session/update", &session_update(FIRST));
        assert_eq!(
            collector.usage(),
            Some(plain(120, 45)),
            "the session figure moved the collector's usage"
        );
        assert_eq!(rec.live_usage(), Some(FIRST));
        // One update with both: the collector takes `usage`, the session figure goes to the recorder.
        collector.on_notification(
            "session/update",
            &json!({"sessionId": "s-1", "update": {"sessionUpdate": "usage_update", "usage": {"inputTokens": 130, "outputTokens": 46},
                "_meta": {"harness": {"sessionUsage": counts(SECOND)}}}}),
        );
        assert_eq!(collector.usage(), Some(plain(130, 46)));
        assert_eq!(
            rec.live_usage(),
            Some(SECOND),
            "the heartbeats' figure is the engine's session figure"
        );
    }

    #[test]
    fn i1335_the_opencode_usage_update_sends_what_the_base_sends() {
        // The `usage_update` frame of a real OpenCode 2.2.6 turn (`used`, `size` and `cost`, no token counts), then the answer's usage.
        let trace = std::fs::read_to_string(
            common::repo_root()
                .join("crates/agentd/tests/b791_traces/opencode-2.2.6-plain-turn-tools.jsonl"),
        )
        .unwrap();
        let frame: Value = trace
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| v["msg"]["params"].clone())
            .find(|p| p["update"]["sessionUpdate"] == "usage_update")
            .expect("the trace holds a usage_update");
        assert!(frame["update"].get("_meta").is_none(), "{frame}");
        let rec = EventRecorder::new("r1", "direct");
        rec.send_live_usage(Arc::new(|| None));
        let mut collector = DirectCollector::new(rec.clone());
        collector.on_notification("session/update", &frame);
        assert_eq!(collector.usage(), None);
        assert_eq!(
            rec.live_usage(),
            None,
            "a frame with no token counts gave a figure"
        );
        // The answer of the prompt reported 480 and 20: the driver's tally, the base's figure.
        rec.note_tally(Some(plain(480, 20)));
        collector.on_notification("session/update", &frame);
        assert_eq!(rec.live_usage(), Some(plain(480, 20)));
        assert_eq!(collector.usage(), None);
    }

    #[test]
    fn i1335_a_session_figure_with_a_partial_member_names_reads_missing_counts_as_zero() {
        // The names `read_usage` accepts, in their Converse and snake_case forms, and a missing count read as 0.
        let rec = EventRecorder::new("r1", "direct");
        rec.send_live_usage(Arc::new(|| None));
        let mut collector = DirectCollector::new(rec.clone());
        collector.on_notification(
            "session/update",
            &json!({"sessionId": "s-1", "update": {"sessionUpdate": "usage_update", "_meta": {"harness": {"sessionUsage":
                {"input_tokens": 7, "outputTokens": 3, "cacheReadInputTokens": 11}}}}}),
        );
        assert_eq!(
            rec.live_usage(),
            Some(Usage {
                input_tokens: 7,
                output_tokens: 3,
                cache_read_input_tokens: 11,
                cache_write_input_tokens: 0,
            })
        );
        assert_eq!(collector.usage(), None);
        // A member that is no object gives nothing.
        let other = EventRecorder::new("r1", "direct");
        other.send_live_usage(Arc::new(|| None));
        let mut c2 = DirectCollector::new(other.clone());
        c2.on_notification(
            "session/update",
            &json!({"sessionId": "s-1", "update": {"sessionUpdate": "usage_update", "_meta": {"harness": {"sessionUsage": 5}}}}),
        );
        assert_eq!(other.live_usage(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1335_with_the_switch_off_no_beat_carries_the_session_figure() {
        let dir = common::scratch("i1335-session-off");
        let steps = dir.join("steps");
        std::fs::write(&steps, HOLD).unwrap();
        let off: CfgEdit = Box::new(|cfg| cfg.direct.live_usage = false);
        let d = Direct::start(Opts {
            scenario: "session_usage_streams",
            engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
            timeout_s: TURN_LIMIT_S,
            edit_cfg: Some(off),
            ..Opts::default()
        })
        .await;
        let (code, text) = d.post().await;
        assert_eq!(code, 200, "{text}");
        until(&d, "the engine got its prompt", || {
            !d.prompts_received().is_empty()
        })
        .await;
        std::fs::write(&steps, "5\n").unwrap();
        until(&d, "the engine wrote both session figures", || {
            d.fake_engine_log().matches("sessionUsage").count() >= 2
        })
        .await;
        n_more_beats(&d, 5, "five beats after the session figures").await;
        let all = d.aws.heartbeats();
        assert!(
            all.iter().all(|h| h.usage.is_none()),
            "AGENTD_LIVE_USAGE=off sends no member: {all:?}"
        );
        std::fs::write(&steps, GO_ON).unwrap();
        let resp = d.wait_result().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    }
}

// ---- the engine's session figure: the recorder ----------------------------------------------------------------------------------

/// Issue 1335: the recorder keeps the engine's newest session figure for the session it belongs to (`note_session_usage`), seals it at a
/// fresh session (`note_session_start`) and sends it only when it is no lower in any count than the figure of today.
mod session_recorder {
    use super::flusher::{Sink, flushing, u};
    use super::*;
    use agentd::events::EventRecorder;
    use std::sync::{Arc, Mutex};

    fn of(input: u64, output: u64, read: u64, write: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_input_tokens: read,
            cache_write_input_tokens: write,
        }
    }

    fn told() -> Arc<EventRecorder> {
        let rec = EventRecorder::new("r1", "direct");
        rec.send_live_usage(Arc::new(|| None));
        rec
    }

    #[tokio::test(start_paused = true)]
    async fn i1335_two_beats_inside_one_open_prompt_carry_two_rising_session_figures_with_their_four_counts()
     {
        let rec = told();
        let sink = Arc::new(Sink::default());
        // An answered prompt: the tally is set.
        rec.note_tally(Some(u(1)));
        let f = flushing(&rec, &sink, None);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let at_start = sink.beats().len();
        tokio::time::sleep(Duration::from_secs(60)).await;
        // The next prompt is open: the engine reports two model calls of its session, one before each beat.
        rec.note_session_usage(1, of(2_000, 300, 50_000, 7_000));
        tokio::time::sleep(Duration::from_secs(60)).await;
        rec.note_session_usage(1, of(4_100, 620, 101_000, 7_900));
        tokio::time::sleep(Duration::from_secs(60)).await;
        let usage: Vec<Option<Usage>> = sink.beats()[at_start..].iter().map(|b| b.usage).collect();
        assert_eq!(
            usage,
            [
                Some(u(1)),
                Some(of(2_000, 300, 50_000, 7_000)),
                Some(of(4_100, 620, 101_000, 7_900)),
            ],
            "the tally, then each session figure exactly"
        );
        f.stop().await;
    }

    #[test]
    fn i1335_the_first_sessions_figure_counts_with_no_session_start() {
        let rec = told();
        rec.note_session_usage(1, of(10, 20, 30, 40));
        assert_eq!(rec.live_usage(), Some(of(10, 20, 30, 40)));
        // A figure of a session that never started is no figure of this one.
        let other = told();
        other.note_session_usage(2, of(10, 20, 30, 40));
        assert_eq!(other.live_usage(), None);
        other.note_session_usage(0, of(10, 20, 30, 40));
        assert_eq!(other.live_usage(), None);
    }

    #[test]
    fn i1335_a_fresh_session_seals_the_base_once_and_ignores_late_lower_and_old_figures() {
        let rec = told();
        rec.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        rec.note_session_start(2);
        // No figure of session 2 is held yet: the answer is today's figure (no tally and no outside part here, so none).
        assert_eq!(rec.live_usage(), None);
        // A late update of the old session is ignored.
        rec.note_session_usage(1, of(5_000, 500, 90_000, 9_000));
        assert_eq!(rec.live_usage(), None);
        // The new session's own figure is added to the sealed base, exactly.
        rec.note_session_usage(2, of(200, 20, 4_000, 600));
        assert_eq!(rec.live_usage(), Some(of(1_200, 120, 24_000, 3_600)));
        // A lower snapshot, and one lower in one cache count only, are ignored; a duplicate keeps the figure.
        rec.note_session_usage(2, of(100, 10, 2_000, 300));
        assert_eq!(rec.live_usage(), Some(of(1_200, 120, 24_000, 3_600)));
        rec.note_session_usage(2, of(900, 90, 9_000, 599));
        assert_eq!(rec.live_usage(), Some(of(1_200, 120, 24_000, 3_600)));
        rec.note_session_usage(2, of(200, 20, 4_000, 600));
        assert_eq!(rec.live_usage(), Some(of(1_200, 120, 24_000, 3_600)));
        rec.note_session_usage(2, of(300, 20, 4_000, 600));
        assert_eq!(rec.live_usage(), Some(of(1_300, 120, 24_000, 3_600)));
        // A second start with the same number seals nothing again: the base stays what it was, and the held figure still bounds the next.
        rec.note_session_start(2);
        assert_eq!(rec.live_usage(), Some(of(1_300, 120, 24_000, 3_600)));
        rec.note_session_usage(2, of(100, 10, 2_000, 300));
        assert_eq!(rec.live_usage(), Some(of(1_300, 120, 24_000, 3_600)));
    }

    #[test]
    fn i1335_a_seal_with_no_figure_of_its_session_held_is_taken_again_at_the_next_start() {
        // A start seals and then never begins its session (it fails before the collector gets the new number, and no load tells the recorder
        // `note_session_loaded`): a figure under the old number is ignored, and the start tried again under the same number seals again with
        // the figure of its own moment (here the tally, above the old base in every count).
        let rec = told();
        rec.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        rec.note_tally(Some(of(1_000, 100, 20_000, 3_000)));
        rec.note_session_start(2);
        // A figure under number 1 is ignored, and the figure is today's.
        rec.note_session_usage(1, of(400, 40, 8_000, 900));
        assert_eq!(rec.live_usage(), Some(of(1_000, 100, 20_000, 3_000)));
        rec.note_tally(Some(of(1_500, 150, 30_000, 4_000)));
        assert_eq!(rec.live_usage(), Some(of(1_500, 150, 30_000, 4_000)));
        // The next fresh session gets number 2: the seal is taken again, at this moment.
        rec.note_session_start(2);
        rec.note_session_usage(2, of(10, 1, 100, 10));
        assert_eq!(rec.live_usage(), Some(of(1_510, 151, 30_100, 4_010)));
    }

    #[test]
    fn i1335fix_a_second_seal_under_the_same_number_keeps_the_larger_whole_figure() {
        // A start under number 2 seals the first session's whole figure; the start fails before its session begins and is tried again
        // under the same number with no figure of session 2 held. Today's figure (the tally) is lower than the sealed base: the base stays.
        let rec = told();
        rec.note_tally(Some(of(100, 10, 1_000, 100)));
        rec.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        rec.note_session_start(2);
        assert_eq!(rec.live_usage(), Some(of(100, 10, 1_000, 100)));
        rec.note_session_start(2);
        rec.note_session_usage(2, of(10, 1, 100, 10));
        assert_eq!(
            rec.live_usage(),
            Some(of(1_010, 101, 20_100, 3_010)),
            "the second seal dropped what the first session spent"
        );
        // Today's figure above the old base in one count and below it in another is no larger whole figure: the old base stays.
        let mixed = told();
        mixed.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        mixed.note_session_start(2);
        mixed.note_tally(Some(of(2_000, 50, 20_000, 3_000)));
        mixed.note_session_start(2);
        mixed.note_session_usage(2, of(10, 1, 100, 10));
        assert_eq!(
            mixed.live_usage(),
            Some(of(2_000, 50, 20_000, 3_000)),
            "the candidate below today's figure in one count gives today's"
        );
        mixed.note_session_usage(2, of(1_000, 1, 100, 10));
        assert_eq!(mixed.live_usage(), Some(of(2_000, 101, 20_100, 3_010)));
        // No figure of today at the second seal (no tally and no outside part): the base before stays.
        let none = told();
        none.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        none.note_session_start(2);
        assert_eq!(none.live_usage(), None);
        none.note_session_start(2);
        none.note_session_usage(2, of(10, 1, 100, 10));
        assert_eq!(
            none.live_usage(),
            Some(of(1_010, 101, 20_100, 3_010)),
            "a second seal with no figure of today dropped the base"
        );
    }

    #[test]
    fn i1335fix_a_seal_after_a_loaded_session_that_sent_no_figure_keeps_the_larger_whole_figure() {
        // The engine dies and the restarted one loads the session: the start sealed number 2 and the load moved the recorder back to 1. The
        // loaded session sends no figure and the engine dies again: the next start seals number 2 again with no figure held, and today's
        // figure (the tally) is below what the first session spent. The base sealed before stays.
        let rec = told();
        rec.note_tally(Some(of(100, 10, 1_000, 100)));
        rec.note_session_usage(1, of(1_000, 100, 20_000, 3_000));
        rec.note_session_start(2);
        rec.note_session_loaded(1);
        rec.note_session_start(2);
        rec.note_session_usage(2, of(10, 1, 100, 10));
        assert_eq!(
            rec.live_usage(),
            Some(of(1_010, 101, 20_100, 3_010)),
            "the seal after the load dropped what the first session spent"
        );
    }

    #[test]
    fn i1335fix_a_seal_with_a_session_figure_held_takes_the_figure_of_the_moment() {
        // A session figure is held, and today's figure won the selector (the candidate is below it in one count) while it is below the
        // old base in another: a fresh start with a figure held seals the figure of the moment, never the old base.
        let rec = told();
        rec.note_session_usage(1, of(100, 100, 100, 100));
        rec.note_session_start(2);
        rec.note_session_usage(2, of(0, 0, 0, 0));
        rec.note_tally(Some(of(200, 50, 100, 100)));
        assert_eq!(rec.live_usage(), Some(of(200, 50, 100, 100)));
        rec.note_session_start(3);
        rec.note_session_usage(3, of(1, 1, 1, 1));
        assert_eq!(
            rec.live_usage(),
            Some(of(201, 51, 101, 101)),
            "the seal with a figure held kept the old base"
        );
    }

    #[test]
    fn i1335_a_start_that_another_start_overtook_while_it_read_the_figure_writes_nothing() {
        // The seal reads the modules' part with no lock held. A start that runs meanwhile (here from inside that read) moves the session on:
        // the overtaken start writes nothing, so the inner start's base and number stay.
        let rec = told();
        rec.note_session_usage(1, of(100, 10, 1_000, 100));
        let inner = Arc::downgrade(&rec);
        let entered = Arc::new(Mutex::new(false));
        let e = entered.clone();
        rec.send_live_usage(Arc::new(move || {
            let mut first = e.lock().unwrap();
            if !*first {
                *first = true;
                drop(first);
                if let Some(r) = inner.upgrade() {
                    r.note_session_start(3);
                }
            }
            None
        }));
        // Start 2 reads the figure; inside its read start 3 seals the figure of that moment (the session-1 figure) and takes number 3.
        rec.note_session_start(2);
        assert!(*entered.lock().unwrap(), "the source was read");
        // Session 3 is current: a figure of session 2 is ignored (no session-3 figure is held yet, so the answer is today's: none here),
        // and session 3's figure is added to the base the inner start sealed.
        rec.note_session_usage(2, of(7, 7, 7, 7));
        assert_eq!(rec.live_usage(), None);
        rec.note_session_usage(3, of(1, 1, 1, 1));
        assert_eq!(rec.live_usage(), Some(of(101, 11, 1_001, 101)));
    }

    #[test]
    fn i1335_the_seal_takes_the_figure_of_the_moment_with_the_tally_and_the_outside_part() {
        let rec = EventRecorder::new("r1", "direct");
        let outside = Arc::new(Mutex::new(Some(of(1, 1, 1, 1))));
        let o = outside.clone();
        rec.send_live_usage(Arc::new(move || *o.lock().unwrap()));
        rec.note_tally(Some(of(10, 10, 10, 10)));
        rec.note_session_usage(1, of(50, 50, 50, 50));
        assert_eq!(rec.live_usage(), Some(of(50, 50, 50, 50)));
        // The driver seals the session (its tally takes what the session used), then the new session begins.
        rec.note_tally(Some(of(60, 60, 60, 60)));
        rec.note_session_start(2);
        assert_eq!(rec.live_usage(), Some(of(61, 61, 61, 61)));
        rec.note_session_usage(2, of(5, 5, 5, 5));
        assert_eq!(rec.live_usage(), Some(of(66, 66, 66, 66)));
        // The base is the sealed figure of that moment: a later rise of the outside part is no part of it.
        *outside.lock().unwrap() = Some(of(2, 2, 2, 2));
        assert_eq!(rec.live_usage(), Some(of(66, 66, 66, 66)));
    }

    #[test]
    fn i1335_the_selector_takes_the_whole_candidate_or_the_whole_figure_of_today() {
        let rec = told();
        rec.note_tally(Some(of(100, 100, 100, 100)));
        // Below today's figure in one count: today's figure, whole.
        rec.note_session_usage(1, of(500, 500, 500, 99));
        assert_eq!(rec.live_usage(), Some(of(100, 100, 100, 100)));
        // Equal counts: the candidate.
        let eq = told();
        eq.note_tally(Some(of(100, 100, 100, 100)));
        eq.note_session_usage(1, of(100, 100, 100, 100));
        assert_eq!(eq.live_usage(), Some(of(100, 100, 100, 100)));
        // Equal in one count, above in the others: the candidate.
        let mixed = told();
        mixed.note_tally(Some(of(100, 100, 100, 100)));
        mixed.note_session_usage(1, of(100, 200, 300, 400));
        assert_eq!(mixed.live_usage(), Some(of(100, 200, 300, 400)));
        // No figure of today: the candidate.
        let alone = told();
        alone.note_session_usage(1, of(0, 0, 0, 0));
        assert_eq!(alone.live_usage(), Some(of(0, 0, 0, 0)));
    }

    #[test]
    fn i1335_a_recorder_never_told_and_a_stopped_recorder_send_no_session_figure() {
        // Never told (with `AGENTD_LIVE_USAGE=off` `direct::mod` never calls `send_live_usage`).
        let rec = EventRecorder::new("r1", "direct");
        rec.note_session_usage(1, of(10, 20, 30, 40));
        assert_eq!(rec.live_usage(), None);
        rec.note_session_start(2);
        rec.note_session_usage(2, of(10, 20, 30, 40));
        assert_eq!(rec.live_usage(), None);
        // Stopped: no figure from then on, though a session figure is held.
        let stopped = told();
        stopped.note_session_usage(1, of(10, 20, 30, 40));
        assert_eq!(stopped.live_usage(), Some(of(10, 20, 30, 40)));
        stopped.stop_live_usage();
        assert_eq!(stopped.live_usage(), None);
        stopped.note_session_usage(1, of(11, 21, 31, 41));
        assert_eq!(stopped.live_usage(), None);
    }
}
