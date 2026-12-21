//! Issue 1335: the worker's plain heartbeat carries the open turn's usage so far (`HeartbeatRequest.usage`), so a long first turn shows its
//! tokens before it ends. The figure is the turn's final formula restricted to what is known so far: the driver's tally of the answered
//! prompts (else the engine's streamed figure) plus what the modules saw outside the answered prompts so far. It rides on every plain
//! heartbeat once the session has one, the same figure again when it did not change; never on the session's first heartbeat, never on the
//! notice of an end, and never with `AGENTD_LIVE_USAGE=off`. The flusher makes no other call for it: N beats are N heartbeats.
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
