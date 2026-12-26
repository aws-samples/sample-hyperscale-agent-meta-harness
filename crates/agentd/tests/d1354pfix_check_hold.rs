//! Review of issue 1354's first run (D1354p): the check hold's entry, the check path on every run, and the branches of the hold no test
//! drove. Whole runs of the REAL message module in the real driver against the fake engine with the measured behaviour of the pinned
//! engine (`FAKE_ACP_CLINE=1`), the server model `MemoryStore` as the control plane.
//!
//! * Ruling 1 (finding 1): the hold opens only when every module voted at the last seal that the run is over. A run with `checkWaitS`
//!   whose last prompt ends in an error posts no `check-wait` and ends as the same run without `checkWaitS`.
//! * Ruling 2 (finding 2): a claimed message that carries `check` takes the check path on a run without `checkWaitS` too: a pass is taken
//!   (`check-taken`, `stale`) and reaches no engine, a fail is the block prompt (`feedback`); `summary.check` stays absent.
//! * Finding 4: a seal that closed admission (a spent allowance, too little time left, the real seal before) ends the hold: no result
//!   can be admitted any more.
//! * Finding 5: a `check-taken` that could not be posted is owed and posted again at the seal.
//! * Ruling 3 (finding 3): a candidate that cannot be made (`check-wait-not-held`), the hold after a review round, an engine that exits
//!   during the hold (`no-result`), a module's stop during the hold, and a prompt and a stop of the real seal after the hold.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::hooks::{DirectHook, TurnEnd, TurnVote};
use agentd::direct::messages::{Message, Mode, Op, Settings, State};
use direct_messages_world::*;
use harness_protocol::direct::{DirectCheckState, DirectOutcome, REVIEW_RAN};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const OTHER_HEAD: &str = "89abcdef0123456789abcdef0123456789abcdef";
const DONE_TASK: &str = r#"{"work_ms": 200, "say": "DONE: the work is finished."}"#;
const REVIEW_START: &str = "Review this delivery as the maintainer";

/// What a world is made of: the request's hold (`None`: no `checkWaitS`), the task's directive, the stage's review round and the
/// messages module's settings.
pub struct Rig {
    pub hold_s: Option<u32>,
    pub task: &'static str,
    pub review: bool,
    pub settings: Settings,
}

impl Default for Rig {
    fn default() -> Self {
        Self {
            hold_s: Some(600),
            task: DONE_TASK,
            review: false,
            settings: quick(),
        }
    }
}

pub async fn world(rig: Rig) -> World {
    let mut extra = json!({});
    if let Some(s) = rig.hold_s {
        extra["checkWaitS"] = json!(s);
    }
    let review = rig.review;
    World::start_scenario_opts(
        direct_support::Opts {
            prompt: directive(rig.task),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "200")]),
            edit_cfg: Some(Box::new(move |c: &mut agentd::config::Config| {
                if let Some(edit) = cfg() {
                    edit(c);
                }
                if review {
                    c.direct.review_round = true;
                    c.direct.review_guard = Duration::from_secs(60);
                }
            })),
            timeout_s: 900,
            check_wait_s: rig.hold_s,
            request_extra: Some(extra),
            ..direct_support::Opts::default()
        },
        rig.settings,
        &pid_dir(),
    )
    .await
}

fn progress(w: &World, kind: &str) -> Vec<Value> {
    w.d.aws.progress(kind).into_iter().map(|(_, v)| v).collect()
}

fn takens(w: &World) -> Vec<String> {
    progress(w, "check-result")
        .iter()
        .filter_map(|v| v["taken"].as_str().map(str::to_string))
        .collect()
}

pub fn check(head: &str, outcome: &str) -> harness_protocol::messages::CheckResult {
    serde_json::from_value(json!({"roundId": "R-21", "headSha": head, "outcome": outcome,
        "failingTests": ["tests/test_calc.py::test_mod"], "uncoveredLines": ["calc.py:3"], "logRefs": ["private-log-21"]}))
    .unwrap()
}

pub fn message(id: &str, text: &str, epoch: String) -> Message {
    Message {
        id: id.into(),
        text: text.into(),
        mode: Mode::Next,
        epoch,
        seq: 0,
    }
}

/// Waits for the `n`-th hold and returns its head.
pub async fn nth_head(w: &World, n: usize) -> String {
    w.until(&format!("hold {n}"), 120, |w| {
        progress(w, "check-wait").len() >= n
    })
    .await;
    progress(w, "check-wait")[n - 1]["headSha"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Ends every process of the run's engine (the tag agentd puts in the engine's environment), as a crash would.
fn kill_engine(w: &World) -> usize {
    let want = format!("AGENTD_ENGINE_TAG={}", w.hook.tag());
    let mut n = 0;
    for e in std::fs::read_dir("/proc").unwrap().filter_map(Result::ok) {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if std::fs::read(e.path().join("environ"))
            .is_ok_and(|b| b.split(|x| *x == 0).any(|x| x == want.as_bytes()))
        {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
            n += 1;
        }
    }
    n
}

// ---- ruling 1 -----------------------------------------------------------------------------------------------------------------------

const FAILING: &str = r#"{"work_ms": 200, "error": {"code": -32602, "message": "Invalid params: the request was refused"}}"#;

async fn failing_run(hold_s: Option<u32>) -> World {
    let w = world(Rig {
        hold_s,
        task: FAILING,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    let _ = run.await.unwrap();
    w
}

/// Ruling 1: the last prompt ends in an error that no try answers, so no module was asked the seal: no hold opens, and the run ends as the
/// same run without `checkWaitS`.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_last_prompt_that_ends_in_an_error_opens_no_hold_and_ends_as_on_the_base() {
    let (held, plain) = tokio::join!(failing_run(Some(5)), failing_run(None));
    assert!(
        progress(&held, "check-wait").is_empty(),
        "TRIGGER: an unanswered last prompt opened a hold: {:?}",
        progress(&held, "check-wait")
    );
    assert!(progress(&held, "check-result").is_empty());
    let (a, b) = (held.d.summary(), plain.d.summary());
    assert_eq!(
        (a.outcome, a.label.as_str()),
        (b.outcome, b.label.as_str()),
        "{a:?}\n{b:?}"
    );
    assert_ne!(a.outcome, DirectOutcome::ReportedDone, "{a:?}");
    assert_eq!(
        held.d.prompts_received().len(),
        plain.d.prompts_received().len()
    );
}

// ---- ruling 2 -----------------------------------------------------------------------------------------------------------------------

/// A run without `checkWaitS` whose work turn runs long enough for a message sent during it to be claimed at its end.
async fn no_hold_world() -> World {
    world(Rig {
        hold_s: None,
        task: r#"{"work_ms": 3000, "say": "DONE: the work is finished."}"#,
        ..Rig::default()
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_pass_on_a_run_without_check_wait_s_is_taken_stale_and_reaches_no_engine() {
    let w = no_hold_world().await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            message("m1", "Round R-21 passed on the head.", epoch),
            check(OTHER_HEAD, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let p = w.d.prompts_received();
    assert!(
        p.iter().all(|p| !p.contains("Round R-21")),
        "TRIGGER: a passed result went to the engine as a prompt: {p:#?}"
    );
    assert_eq!(takens(&w), ["stale"], "{:?}", progress(&w, "check-result"));
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 0 }),
        "{:?}",
        w.store.calls()
    );
    assert!(
        w.store.calls().iter().any(|c| c == "check-taken m1"),
        "{:?}",
        w.store.calls()
    );
    assert!(progress(&w, "check-wait").is_empty());
    assert!(w.d.summary().check.is_none(), "D.1: no hold, no check");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_fail_on_a_run_without_check_wait_s_is_the_block_prompt_as_feedback() {
    let w = no_hold_world().await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            message("m1", "Round R-21 failed on the head.", epoch),
            check(OTHER_HEAD, "failed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let p = w.d.prompts_received();
    let prompt = p
        .iter()
        .find(|p| p.starts_with("Round R-21 failed"))
        .expect("the fail went out as a prompt");
    for words in [
        "```",
        "round: R-21",
        &format!("head: {OTHER_HEAD}"),
        "tests/test_calc.py::test_mod",
        "calc.py:3",
    ] {
        assert!(
            prompt.contains(words),
            "TRIGGER: {words:?} is not in the prompt: {prompt}"
        );
    }
    assert!(!prompt.contains("private-log"), "{prompt}");
    assert_eq!(
        takens(&w),
        ["feedback"],
        "{:?}",
        progress(&w, "check-result")
    );
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { turn }) if turn > 0),
        "{:?}",
        w.store.state("m1")
    );
    assert!(w.d.summary().check.is_none(), "D.1: no hold, no check");
}

// ---- finding 4 ----------------------------------------------------------------------------------------------------------------------

/// A stage whose continuation allowance is spent at the first done-looking stop: the seal of the hold closes admission (`limit-reached`),
/// so no result can be admitted and no hold opens.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_spent_allowance_at_the_last_seal_opens_no_hold() {
    let mut settings = quick();
    settings.max_turns = Some(0);
    let w = world(Rig {
        settings,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    let ended = tokio::time::timeout(Duration::from_secs(150), run).await;
    assert!(
        ended.is_ok(),
        "TRIGGER: the run held for a result after its seal closed admission; store calls: {:?}",
        w.store.calls()
    );
    assert!(
        progress(&w, "check-wait").is_empty(),
        "{:?}",
        progress(&w, "check-wait")
    );
    assert!(!w.store.admission_open());
    let c = w.d.summary().check.unwrap();
    assert_eq!((c.state, c.holds), (DirectCheckState::None, 0));
}

/// Too little time is left during the hold (the messages module's `min_left`, a stage's setting): the hold's seal closes admission
/// (`terminal`) and the hold ends at once, with `no-result`, long before its bound.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_seal_inside_the_hold_that_closes_admission_ends_the_hold() {
    let mut settings = quick();
    // The run's deadline is about 900 s after its start: the seals are normal for its first two minutes, then terminal.
    settings.min_left = Duration::from_secs(780);
    let w = world(Rig {
        settings,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    let _ = nth_head(&w, 1).await;
    let ended = tokio::time::timeout(Duration::from_secs(250), run).await;
    assert!(
        ended.is_ok(),
        "TRIGGER: the hold kept waiting after its seal closed admission; store calls: {:?}",
        w.store.calls()
    );
    assert_eq!(takens(&w), ["no-result"]);
    assert!(
        w.store.calls().iter().any(|c| c.ends_with(" terminal")),
        "{:?}",
        w.store.calls()
    );
    assert!(!w.store.admission_open());
}

// ---- finding 5 ----------------------------------------------------------------------------------------------------------------------

/// `check-taken` fails for every try of its first call: it is owed and posted again at the seal, so the message ends delivered with no
/// turn and the seal closes admission.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_check_taken_that_could_not_be_posted_is_posted_again_at_the_seal() {
    let w = no_hold_world().await;
    w.store.fail(Op::CheckTaken, 3);
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            message("m1", "Round R-21 passed on the head.", epoch.clone()),
            check(OTHER_HEAD, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 0 }),
        "TRIGGER: the outcome was not posted again: {:?}",
        w.store.calls()
    );
    let calls = w.store.calls();
    assert!(
        calls.iter().filter(|c| *c == "check-taken m1").count() >= 4,
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| *c == format!("seal {epoch} normal")),
        "{calls:?}"
    );
}

// ---- ruling 3: the branches of the hold ---------------------------------------------------------------------------------------------

/// The copy of the end cannot be saved, so no candidate is made: the run is told (`check-wait-not-held`) and ends as it would have.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_candidate_that_cannot_be_made_is_named_and_the_run_ends() {
    let w = world(Rig::default()).await;
    w.d.aws.fail_puts("snapshot.bundle", u32::MAX);
    let run = w.run();
    w.pump();
    let ended = tokio::time::timeout(Duration::from_secs(300), run).await;
    assert!(ended.is_ok(), "the run did not end");
    let notes: Vec<Value> = progress(&w, "notify")
        .into_iter()
        .filter(|v| v["reason"] == "check-wait-not-held")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", progress(&w, "notify"));
    assert!(
        notes[0]["detail"].as_str().is_some_and(|d| !d.is_empty()),
        "{}",
        notes[0]
    );
    assert!(progress(&w, "check-wait").is_empty());
    assert!(!w.store.admission_open());
}

/// The stage's review round is on: the round runs first, and the seal after it is the last seal, which holds.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_the_hold_follows_the_review_round() {
    let w = world(Rig {
        review: true,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    let head = nth_head(&w, 1).await;
    let p = w.d.prompts_received();
    assert!(
        p.len() >= 2 && p[1].starts_with(REVIEW_START),
        "the round's prompt went out before the hold: {p:#?}"
    );
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            message("m1", "Round R-21 passed.", epoch),
            check(&head, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let s = w.d.summary();
    assert_eq!(
        s.review.as_ref().map(|r| r.status.as_str()),
        Some(REVIEW_RAN),
        "{s:?}"
    );
    assert_eq!(takens(&w), ["released"]);
    let c = s.check.unwrap();
    assert_eq!(
        (c.state, c.head_sha.as_str(), c.holds),
        (DirectCheckState::Passed, head.as_str(), 1)
    );
    assert_eq!(s.git.head_sha.as_deref(), Some(head.as_str()));
}

/// The engine exits while the run holds: the hold ends at once with `no-result`, long before its bound.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_an_engine_that_exits_during_the_hold_ends_it_with_no_result() {
    let w = world(Rig::default()).await;
    let run = w.run();
    w.pump();
    let _ = nth_head(&w, 1).await;
    assert!(kill_engine(&w) > 0, "no engine process found");
    let ended = tokio::time::timeout(Duration::from_secs(200), run).await;
    assert!(ended.is_ok(), "the hold outlived the engine");
    assert_eq!(
        takens(&w),
        ["no-result"],
        "TRIGGER: the session's end left the hold without a result: {:?}",
        progress(&w, "check-result")
    );
    // The record names the wait there was (seconds), not the bound of 600 s.
    let r = progress(&w, "check-result");
    assert!(
        r[0]["waitS"].as_u64().is_some_and(|s| s < 120),
        "the hold held seconds, not its bound: {}",
        r[0]
    );
    assert_eq!(w.d.summary().check.unwrap().state, DirectCheckState::None);
}

/// A module of the test, registered after the messages module. With `stop_in_hold` it ends the run at its second ask of the hold's seal
/// (the first is the last seal itself); without, it votes at the real seals: a prompt at the first (after the hold), a stop at the second.
#[derive(Default)]
struct Voter {
    stop_in_hold: bool,
    /// The first real seal ends the run (no prompt first).
    stop_at_once: bool,
    asks_in_hold: AtomicU32,
    real_seals: AtomicU32,
}

const STOP_WORDS: &str = "the test module ends the run";
const AGAIN: &str = "One more change after the hold.";

impl DirectHook for Voter {
    fn name(&self) -> &'static str {
        "d1354p-voter"
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.stop_in_hold {
                return TurnVote::Done;
            }
            match self.real_seals.fetch_add(1, Ordering::SeqCst) {
                0 if !self.stop_at_once => TurnVote::Prompt(format!(
                    "{AGAIN} @fake{}",
                    json!({"write": {"path": "again.txt", "text": "again"}})
                )),
                _ => TurnVote::Stop {
                    detail: STOP_WORDS.into(),
                },
            }
        })
    }

    fn on_seal_before_hold<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.stop_in_hold && self.asks_in_hold.fetch_add(1, Ordering::SeqCst) >= 1 {
                return TurnVote::Stop {
                    detail: STOP_WORDS.into(),
                };
            }
            TurnVote::Done
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_modules_stop_during_the_hold_ends_the_run() {
    let w = world(Rig::default()).await;
    let voter = Arc::new(Voter {
        stop_in_hold: true,
        ..Voter::default()
    });
    let run = w.run_around(Vec::new(), vec![voter.clone() as Arc<dyn DirectHook>]);
    w.pump();
    let ended = tokio::time::timeout(Duration::from_secs(200), run).await;
    assert!(ended.is_ok(), "the run did not end at the module's stop");
    assert_eq!(progress(&w, "check-wait").len(), 1);
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    assert!(
        s.detail.as_deref().is_some_and(|d| d.contains(STOP_WORDS)),
        "{s:?}"
    );
    assert!(!w.store.admission_open());
}

#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_the_real_seal_after_a_hold_may_send_a_prompt_or_end_the_run() {
    let w = world(Rig {
        hold_s: Some(3),
        ..Rig::default()
    })
    .await;
    let voter = Arc::new(Voter::default());
    let run = w.run_around(Vec::new(), vec![voter.clone() as Arc<dyn DirectHook>]);
    w.pump();
    let ended = tokio::time::timeout(Duration::from_secs(200), run).await;
    assert!(ended.is_ok(), "the run did not end");
    // The first hold expires; the real seal closes admission and the test module's prompt goes out. Admission stays closed, so the next
    // last seal opens no hold (finding 4: no result can be admitted any more), and its real seal ends the run with the module's stop.
    let holds = progress(&w, "check-wait");
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(takens(&w), ["no-result"]);
    assert!(
        w.d.prompts_received().iter().any(|p| p.starts_with(AGAIN)),
        "{:#?}",
        w.d.prompts_received()
    );
    assert_eq!(voter.real_seals.load(Ordering::SeqCst), 2);
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    assert!(
        s.detail.as_deref().is_some_and(|d| d.contains(STOP_WORDS)),
        "{s:?}"
    );
    assert_eq!(s.check.unwrap().holds, 1);
    assert!(!w.store.admission_open());
}

/// The real seal after an expired hold ends the run with a module's stop.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_a_stop_at_the_real_seal_after_a_hold_ends_the_run() {
    let w = world(Rig {
        hold_s: Some(2),
        ..Rig::default()
    })
    .await;
    let voter = Arc::new(Voter {
        stop_at_once: true,
        ..Voter::default()
    });
    let run = w.run_around(Vec::new(), vec![voter.clone() as Arc<dyn DirectHook>]);
    w.pump();
    let ended = tokio::time::timeout(Duration::from_secs(200), run).await;
    assert!(ended.is_ok(), "the run did not end");
    assert_eq!(progress(&w, "check-wait").len(), 1);
    assert_eq!(takens(&w), ["no-result"]);
    assert_eq!(voter.real_seals.load(Ordering::SeqCst), 1);
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    assert!(
        s.detail.as_deref().is_some_and(|d| d.contains(STOP_WORDS)),
        "{s:?}"
    );
}

/// The end commit's secret scan leaves a file out of the candidate (issue 1148): the hold names the count (`leftOut`), and the copy the hold
/// names keeps the file. The scanner is the pinned gitleaks of tools.lock, as for issue 1148's tests.
#[tokio::test(flavor = "multi_thread")]
async fn d1354pfix_the_hold_names_the_files_the_scan_left_out() {
    use sha2::Digest;
    // The scanner as `i1148_left_out.rs` finds it (`GITLEAKS_BIN`, then `PATH`), else the worker image's path.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let scanner = std::env::var_os("GITLEAKS_BIN")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&path)
                .map(|d| d.join("gitleaks"))
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| std::path::PathBuf::from("/opt/harness/gate-tools/bin/gitleaks"));
    assert!(
        scanner.is_file(),
        "gitleaks on PATH or GITLEAKS_BIN: the pinned scanner of tools.lock; none at {}",
        scanner.display()
    );
    // A digest under a key-like name, made at run time, as the session record of issue 1148 holds it.
    let digest: String = sha2::Sha256::digest(b"d1354pfix-left-out")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let record = format!("{{\n  \"session\": \"s1\",\n  \"record_key\": \"{digest}\"\n}}\n");
    let task = json!({"work_ms": 200, "say": "DONE: the work is finished.",
        "write": {"path": "records-session-0001.json", "text": record}})
    .to_string();
    let w = World::start_scenario_opts(
        direct_support::Opts {
            prompt: directive(&task),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "200")]),
            edit_cfg: cfg(),
            timeout_s: 900,
            check_wait_s: Some(2),
            request_extra: Some(json!({"checkWaitS": 2})),
            host_gitleaks: Some(Some(scanner)),
            ..direct_support::Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await;
    let run = w.run();
    w.pump();
    let _ = run.await.unwrap();
    let holds = progress(&w, "check-wait");
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0]["leftOut"], 1, "{}", holds[0]);
}

// ---- a now pass during a working turn (issue 1354, fix before release) -------------------------------------------------------------

/// `ham say --now --check-result` while the engine's prompt works: the claim's message carries a check result, which sends no prompt, so
/// the pass cuts no turn, kills no shell and spends no interrupt; it is taken at the turn end.
#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_now_check_result_during_a_working_turn_cuts_no_prompt() {
    let w = world(Rig {
        hold_s: None,
        task: r#"{"stream": {"chunks": 60, "step_ms": 50}, "say": "DONE: the work is finished."}"#,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    w.until("the stream to run", 60, |w| {
        w.log().matches("stream-").count() >= 3
    })
    .await;
    assert_eq!(w.count("prompt-end"), 0, "the prompt is still open");
    let epoch = w.epoch().await;
    let mut m = message("m1", "Round R-21 passed on the head.", epoch);
    m.mode = Mode::Now;
    w.store
        .accept_with_check(m, check(OTHER_HEAD, "passed"))
        .unwrap();
    let _ = run.await.unwrap();
    let log = w.log();
    assert!(
        !log.contains("stop=cancelled"),
        "TRIGGER: a now pass cut the working turn:\n{log}"
    );
    assert_eq!(w.hook.stats().interrupts, 0, "no interrupt was spent");
    assert_eq!(takens(&w), ["stale"], "{:?}", progress(&w, "check-result"));
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 0 }),
        "{:?}",
        w.store.calls()
    );
    assert!(
        w.d.prompts_received()
            .iter()
            .all(|p| !p.contains("Round R-21")),
        "{:?}",
        w.d.prompts_received()
    );
    assert_eq!(w.d.summary().outcome, DirectOutcome::ReportedDone);
}

// ---- the refused result (issue 1354, the maintainers' decision) --------------------------------------------------------------------

/// A stage allows one message-driven turn after done. The hold opens on the candidate, an ordinary message spends the allowance (its turn
/// changes no file), and the owner's failed result for the candidate comes while that turn works: the module refuses it with
/// `continuation-limit`. The summary's `check` reads failed and names the refusal, where it read as if no result came.
#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_check_result_refused_for_the_continuation_limit_reads_failed_with_the_refusal() {
    let mut settings = quick();
    settings.max_turns = Some(1);
    let w = world(Rig {
        settings,
        ..Rig::default()
    })
    .await;
    let run = w.run();
    w.pump();
    let head = nth_head(&w, 1).await;
    let epoch = w.epoch().await;
    w.store
        .accept(message(
            "m1",
            &format!(
                "Look once more. @fake{}",
                json!({"work_ms": 3000, "say": "Nothing to change."})
            ),
            epoch.clone(),
        ))
        .unwrap();
    w.until("the ordinary message went out", 120, |w| {
        w.d.prompts_received()
            .iter()
            .any(|p| p.starts_with("Look once more"))
    })
    .await;
    w.store
        .accept_with_check(
            message("m2", "Round R-21 failed on the head.", epoch),
            check(&head, "failed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    assert!(
        matches!(w.store.state("m2"), Some(State::Rejected(_))),
        "the result was refused: {:?}; calls {:?}",
        w.store.state("m2"),
        w.store.calls()
    );
    let s = w.d.summary();
    assert_eq!(
        s.git.head_sha.as_deref(),
        Some(head.as_str()),
        "the turn changed no file"
    );
    let c = s.check.expect("the summary names the check");
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(
        (c.state, v["refused"].as_str()),
        (DirectCheckState::Failed, Some("continuation-limit")),
        "TRIGGER: a refused result reads as if no result came: {v}"
    );
    assert_eq!(c.message_id.as_deref(), Some("m2"));
    assert_eq!(c.round_id.as_deref(), Some("R-21"));
}

/// The driver's wiring of the hold says what it holds for in its debug form, and never the port.
#[test]
fn d1354pfix_the_wiring_of_the_hold_names_its_bound_and_reserve() {
    struct NoPort;
    impl agentd::direct::check_hold::CheckPort for NoPort {
        fn prepare(&self) -> BoxFuture<'_, Result<agentd::direct::check_hold::Candidate, String>> {
            Box::pin(async { Err("no tree".to_string()) })
        }
    }
    let wiring = agentd::direct::driver::CheckWiring {
        hold: Arc::new(agentd::direct::check_hold::CheckHold::new(
            Duration::from_secs(120),
        )),
        port: Arc::new(NoPort),
        margin: Duration::from_secs(60),
    };
    let text = format!("{wiring:?}");
    assert!(
        text.starts_with("CheckWiring") && text.contains("120s") && text.contains("60s"),
        "{text}"
    );
}
