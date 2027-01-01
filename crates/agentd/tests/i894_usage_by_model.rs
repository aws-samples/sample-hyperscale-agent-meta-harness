//! Issues 894, 21 and 1290: the worker keeps one sum of tokens for each model and size of request and sends it with the turn
//! (`usageByModel`). An engine that streams its session figure gives each model call as the difference of two figures: `short`, or `long` above
//! 272,000 prompt tokens. An engine that reports only the total of a prompt gives that total: `short` when it is at or below the threshold,
//! since no request in it can be above, else `unsplit`. A switch of the route moves the calls after it to the new model.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::direct_failover::{OPUS_GLOBAL, OPUS_US, four, plan};
use agentd::acp::{AcpClient, Activity};
use agentd::direct::Deps;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, run_direct_prompt};
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::events::EventRecorder;
use direct_support::{CfgEdit, Direct, MODEL, Opts};
use harness_protocol::api::v1::ContinueSettings;
use harness_protocol::common::{Protocol, Usage};
use harness_protocol::direct::DirectModelSpec;
use harness_protocol::runtime::TurnOutcome;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const OTHER: &str = "global.anthropic.claude-opus-5-5";

/// One sum as the wire holds it; `counts` are input, output, cache read, cache write.
fn sum(model: &str, size: &str, counts: [u64; 4]) -> Value {
    let [input, output, read, write] = counts;
    json!({"modelId": model, "size": size, "usage": {"inputTokens": input, "outputTokens": output,
        "cacheReadInputTokens": read, "cacheWriteInputTokens": write}})
}

/// The sums of the run's `turn-complete`.
fn sent(d: &Direct) -> Value {
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1, "one turn-complete: {complete:?}");
    serde_json::to_value(&complete[0]).unwrap()["usageByModel"].clone()
}

/// A run of `scenario` whose first route is refused, so it goes on with [`OTHER`].
async fn switched(scenario: &'static str, nudge: Option<ContinueSettings>) -> Direct {
    let d = two_routes(scenario, nudge).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().final_model.as_deref(), Some(OTHER));
    d
}

async fn two_routes(scenario: &'static str, nudge: Option<ContinueSettings>) -> Direct {
    let quick: CfgEdit = Box::new(|c| {
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_probe = false;
    });
    Direct::start(Opts {
        scenario,
        nudge,
        edit_cfg: Some(quick),
        failover: vec![DirectModelSpec {
            id: OTHER.into(),
            region: "us-east-1".into(),
            protocol: Protocol::Converse,
            context_tokens: 1_000_000,
            max_output_tokens: 128_000,
            default_reasoning_effort: None,
        }],
        ..Opts::default()
    })
    .await
}

/// The first prompt holds the four calls of the recorded helper trace (`b791_traces/cline-3.0.71-0022-subagent-usage.jsonl`) and one of
/// 302,000 prompt tokens, then its provider fails; the second, on the other route, one of 302,000 and one of 100.
#[tokio::test(flavor = "multi_thread")]
async fn i894_each_call_is_counted_at_its_own_model_and_size() {
    let d = switched("usage_calls_then_switch", None).await;
    assert_eq!(
        sent(&d),
        json!([
            sum(OTHER, "short", [100, 10, 0, 0]),
            sum(OTHER, "long", [1000, 100, 300_000, 1000]),
            sum(MODEL, "short", [2660, 515, 65_000, 8450]),
            sum(MODEL, "long", [1000, 100, 300_000, 1000]),
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i21_a_prompts_total_above_the_threshold_is_unsplit_and_one_below_it_is_short() {
    let nudge =
        serde_json::from_value(json!({"text": "Continue.", "sha256": "", "maxNudges": 3})).unwrap();
    let d = switched("usage_totals_after_switch", Some(nudge)).await;
    assert_eq!(
        sent(&d),
        json!([
            sum(OTHER, "short", [700, 60, 90_000, 300]),
            sum(OTHER, "unsplit", [5000, 900, 600_000, 8000]),
        ])
    );
}

/// The first engine process streams a figure and dies with its prompt open; the new session's figures start from 0.
#[tokio::test(flavor = "multi_thread")]
async fn i894_the_calls_of_a_session_that_died_and_of_the_new_one_both_count() {
    let d = Direct::start(Opts {
        scenario: "session_usage_dies_then_fresh",
        engine_env: vec![
            ("FAKE_ACP_DIE_ON_PROMPT", "3".to_string()),
            (
                "FAKE_ACP_RESTART_SCENARIO",
                "session_usage_fresh".to_string(),
            ),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = Duration::from_millis(10);
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        })),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        sent(&d),
        json!([sum(MODEL, "short", [1500, 385, 65_000, 9000])])
    );
}

/// The prompt ends on the engine's time limit and the ladder moves the run to the other route. A second try fails there, a third works, and the
/// goal loop's own round, which has no prompt, ends the goal with one request above the threshold.
#[tokio::test(flavor = "multi_thread")]
async fn i894_a_goal_round_after_a_switch_counts_at_the_model_it_ran_on() {
    let d = two_routes("goal_usage_two_models", None).await;
    let settings = GoalSettings::from_lookup(&|k| {
        let v = match k {
            "AGENTD_GOAL_PLUGIN_DIR" => common::plugin_folder().display().to_string(),
            "AGENTD_GOAL_POLL_MS" => "20".into(),
            "AGENTD_GOAL_SETTLE_MS" | "AGENTD_GOAL_DEAD_GRACE_MS" => "150".into(),
            "AGENTD_GOAL_CLAIM_WAIT_MS" => "300".into(),
            _ => return None,
        };
        Some(v)
    });
    let goal =
        GoalHook::for_engine("cline", settings).expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let on: Vec<Option<String>> = d
        .summary()
        .attempts
        .into_iter()
        .map(|a| a.model_id)
        .collect();
    assert_eq!(
        on,
        [MODEL, OTHER, OTHER].map(|m| Some(m.to_string())),
        "the tries"
    );
    assert_eq!(
        sent(&d),
        json!([
            sum(OTHER, "short", [500, 50, 5000, 130]),
            sum(OTHER, "long", [400, 40, 300_000, 80]),
            sum(MODEL, "short", [100, 10, 1000, 50]),
        ])
    );
}

/// The recorder of a run whose engine writes a log of its runs, with the run of the first prompt ended.
struct Rounds {
    rec: Arc<EventRecorder>,
    log: PathBuf,
    spent: u64,
}

impl Rounds {
    fn new(name: &str) -> Self {
        let log = common::scratch(name).join("rounds.jsonl");
        let rec = EventRecorder::new("run", "direct");
        rec.note_rounds(log.clone());
        rec.note_model("first");
        let mut r = Self { rec, log, spent: 0 };
        r.line("start", 1, "a");
        r.call(1);
        r.line("end", 1, "a");
        r
    }

    fn line(&self, ev: &str, n: u64, run: &str) {
        let line = json!({"ev": ev, "n": n, "t": n, "runId": run, "status": "completed"});
        let mut old = std::fs::read_to_string(&self.log).unwrap_or_default();
        old.push_str(&format!("{line}\n"));
        std::fs::write(&self.log, old).unwrap();
    }

    /// One model call of `input` tokens, told as the session's new total.
    fn call(&mut self, input: u64) {
        self.spent += input;
        self.rec.note_session_usage(
            1,
            Usage {
                input_tokens: self.spent,
                ..Usage::default()
            },
        );
    }

    fn sums(&self) -> Vec<(String, u64)> {
        let sums = self.rec.usage_by_model().into_iter();
        sums.map(|m| (m.model_id, m.usage.input_tokens)).collect()
    }
}

fn counted(sums: &[(&str, u64)]) -> Vec<(String, u64)> {
    sums.iter().map(|(m, n)| ((*m).to_string(), *n)).collect()
}

/// A helper agent has a run of its own in the log. One that begins inside the open round is no next round.
#[test]
fn i894_a_helper_of_the_open_round_does_not_begin_the_next_one() {
    let mut r = Rounds::new("i894-helper");
    r.line("start", 2, "b");
    r.rec.note_switch("second");
    r.line("start", 3, "helper");
    r.call(10);
    r.line("end", 2, "helper");
    r.call(20);
    r.line("end", 3, "b");
    // The figure of a run's last call can come after its end line.
    r.call(40);
    r.line("start", 4, "c");
    r.call(100);
    assert_eq!(r.sums(), counted(&[("first", 71), ("second", 100)]));
}

/// Two switches in one round, and one in the round after it, before that round's first call: no round counts at a model it did not run on.
#[test]
fn i894_a_second_switch_leaves_each_round_at_its_model() {
    let mut r = Rounds::new("i894-twice");
    r.line("start", 2, "b");
    r.rec.note_switch("skipped");
    r.rec.note_switch("second");
    r.call(10);
    r.line("end", 2, "b");
    r.line("start", 3, "c");
    r.rec.note_switch("third");
    r.call(100);
    r.line("end", 3, "c");
    // Between the end line and the next start the last figure of the round can still come.
    r.rec.note_switch("fourth");
    r.call(200);
    r.line("start", 4, "d");
    r.call(1000);
    assert_eq!(
        r.sums(),
        counted(&[("first", 11), ("fourth", 1000), ("second", 300)])
    );
}

/// With no round open a switch counts at once: between two rounds, with a helper that outlived its prompt, and in a new session of the same
/// engine process while the round of the session before is still open.
#[test]
fn i894_a_switch_with_no_round_open_counts_at_once() {
    let mut r = Rounds::new("i894-idle");
    r.rec.note_switch("second");
    r.line("start", 2, "b");
    r.line("start", 3, "helper");
    r.call(10);
    r.line("end", 2, "b");
    r.rec.note_switch("third");
    r.line("start", 4, "c");
    r.call(100);
    r.line("end", 3, "helper");
    r.line("end", 4, "c");
    r.line("start", 5, "d");
    r.rec.note_switch("of the session before");
    r.rec.note_session_start(2);
    r.rec.note_model("first");
    r.rec.note_switch("fourth");
    r.rec.note_session_usage(
        2,
        Usage {
            input_tokens: 1000,
            ..Usage::default()
        },
    );
    assert_eq!(
        r.sums(),
        counted(&[
            ("first", 1),
            ("fourth", 1000),
            ("second", 10),
            ("third", 100)
        ])
    );
}

/// The engine can begin its next round before the worker reads the answer of the prompt: that round stays open for a switch. A run whose end
/// line is missing is over once its prompt is answered, so a switch after it counts at once.
#[test]
fn i894_the_answer_of_a_prompt_ends_its_own_run_and_no_later_round() {
    let spent = Usage {
        input_tokens: 1,
        ..Usage::default()
    };
    let mut r = Rounds::new("i894-answer");
    r.rec.note_prompt();
    r.line("start", 2, "b");
    r.call(10);
    r.line("end", 2, "b");
    r.line("start", 3, "c");
    r.rec.note_answered(spent);
    r.rec.note_switch("second");
    r.call(100);
    r.line("end", 3, "c");
    assert_eq!(r.sums(), counted(&[("first", 111)]));
    r.rec.note_prompt();
    r.line("start", 4, "no end line");
    r.call(1000);
    r.rec.note_answered(spent);
    r.rec.note_switch("third");
    r.call(10_000);
    assert_eq!(
        r.sums(),
        counted(&[("first", 111), ("second", 1000), ("third", 10_000)])
    );
}

/// Issue 1541: a round that begins after the switch was asked for and before the worker has read the confirmation runs on the new model. One that
/// was open when the switch was asked for keeps the model it began with. The first prompt's model is refused, so the run moves to the next.
#[tokio::test(start_paused = true)]
async fn i1541_a_round_begun_before_the_confirmation_was_read_counts_at_the_new_model() {
    for (open, model) in [(false, OPUS_GLOBAL), (true, OPUS_US)] {
        let log = common::scratch(&format!("i1541-round-{open}")).join("rounds.jsonl");
        let (to_engine, requests) = tokio::io::duplex(1 << 16);
        let (mut out, from_engine) = tokio::io::duplex(1 << 16);
        let written = log.clone();
        tokio::spawn(async move {
            let mut text = String::new();
            let mut line = |ev: &str, n: u64| {
                let line = json!({"ev": ev, "n": n, "t": n, "runId": format!("r{n}")});
                text.push_str(&format!("{line}\n"));
                std::fs::write(&written, &text).unwrap();
            };
            let options = |m: &str| json!([{"id": "model", "currentValue": m, "options": []}]);
            let (mut lines, mut prompts) = (BufReader::new(requests).lines(), 0);
            while let Ok(Some(asked)) = lines.next_line().await {
                let asked: Value = serde_json::from_str(&asked).unwrap();
                let mut answer = match asked["method"].as_str().unwrap() {
                    "initialize" => json!({"result": {"protocolVersion": 1}}),
                    "session/new" => {
                        json!({"result": {"sessionId": "s-1", "configOptions": options(OPUS_US)}})
                    }
                    "session/set_config_option" => {
                        if !open {
                            line("start", 2);
                        }
                        json!({"result": {"configOptions": options(OPUS_GLOBAL)}})
                    }
                    _ if prompts == 0 => {
                        prompts += 1;
                        line("start", 1);
                        line("end", 1);
                        if open {
                            line("start", 2);
                        }
                        json!({"error": {"code": -32603, "message": "Internal error: The provided model identifier is invalid.",
                            "data": {"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}}})
                    }
                    _ => {
                        let used = json!({"sessionUpdate": "session_info_update",
                            "_meta": {"harness": {"sessionUsage": {"inputTokens": 10}}}});
                        let update = json!({"jsonrpc": "2.0", "method": "session/update",
                            "params": {"sessionId": "s-1", "update": used}});
                        out.write_all(format!("{update}\n").as_bytes())
                            .await
                            .unwrap();
                        json!({"result": {"stopReason": "end_turn"}})
                    }
                };
                answer["jsonrpc"] = json!("2.0");
                answer["id"] = asked["id"].clone();
                out.write_all(format!("{answer}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        let rec = EventRecorder::new("run", "direct");
        rec.note_rounds(log);
        rec.note_model(OPUS_US);
        let activity = Activity::new();
        let mut client = AcpClient::new(from_engine, to_engine).with_activity(activity.clone());
        let mut collector = DirectCollector::new(rec.clone());
        let plan = plan(four());
        let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
        assert_eq!(end.final_model.as_deref(), Some(OPUS_GLOBAL));
        let sums = rec.usage_by_model().into_iter();
        let sums: Vec<_> = sums.map(|m| (m.model_id, m.usage.input_tokens)).collect();
        assert_eq!(sums, counted(&[(model, 10)]), "open {open}");
    }
}

/// A prompt the engine queues behind an open round can be answered with tokens: the answer is the difference of two session totals, and a call
/// of that round can end between them. The round goes on, at the model it began with.
#[test]
fn i894_tokens_in_the_answer_of_a_queued_prompt_do_not_end_the_open_round() {
    let mut r = Rounds::new("i894-queued");
    r.line("start", 2, "b");
    r.rec.note_switch("second");
    // As the driver begins every prompt.
    DirectCollector::new(r.rec.clone()).begin_prompt();
    r.call(10);
    r.rec.note_answered(Usage {
        input_tokens: 10,
        ..Usage::default()
    });
    r.call(20);
    r.line("end", 2, "b");
    r.line("start", 3, "c");
    r.call(100);
    assert_eq!(r.sums(), counted(&[("first", 31), ("second", 100)]));
}

/// A round whose end line is missing holds a switch back only until a later prompt has run and is answered.
#[test]
fn i894_a_round_without_its_end_line_is_over_once_a_later_prompt_ran() {
    let mut r = Rounds::new("i894-lost-end");
    r.line("start", 2, "no end line");
    r.rec.note_switch("second");
    r.call(10);
    r.rec.note_prompt();
    r.line("start", 3, "c");
    r.call(20);
    r.line("end", 2, "c");
    r.rec.note_answered(Usage {
        input_tokens: 20,
        ..Usage::default()
    });
    r.call(100);
    r.rec.note_switch("third");
    r.call(1000);
    assert_eq!(
        r.sums(),
        counted(&[("first", 31), ("second", 100), ("third", 1000)])
    );
}

/// A new engine process numbers its runs from 1 again. A round it begins before the worker reads the answer of the prompt stays open there too.
#[test]
fn i894_after_a_restart_an_answer_ends_its_own_run_and_no_later_round() {
    let mut r = Rounds::new("i894-restart");
    r.line("start", 2, "b");
    r.line("end", 2, "b");
    r.rec.note_model("first");
    r.rec.note_prompt();
    r.line("start", 1, "new a");
    r.call(10);
    r.line("end", 1, "new a");
    r.line("start", 2, "new b");
    r.rec.note_answered(Usage {
        input_tokens: 10,
        ..Usage::default()
    });
    r.rec.note_switch("second");
    r.call(100);
    assert_eq!(r.sums(), counted(&[("first", 111)]));
}

/// The count of runs goes on too: a new process that has begun as many runs as the one before has still run the prompt.
#[test]
fn i894_after_a_restart_an_answered_prompt_has_run() {
    let mut r = Rounds::new("i894-restart-runs");
    r.rec.note_model("first");
    r.rec.note_prompt();
    r.line("start", 1, "no end line");
    r.call(10);
    r.rec.note_answered(Usage {
        input_tokens: 10,
        ..Usage::default()
    });
    r.rec.note_switch("second");
    r.call(100);
    assert_eq!(r.sums(), counted(&[("first", 11), ("second", 100)]));
}

/// The engine's user can write the log. One that shrank is not trusted: it holds no switch back, neither one that waits nor a later one.
#[test]
fn i894_a_damaged_log_holds_no_switch_back() {
    let mut r = Rounds::new("i894-damaged");
    r.line("start", 2, "b");
    r.rec.note_switch("second");
    r.call(10);
    std::fs::write(&r.log, "").unwrap();
    r.call(100);
    r.rec.note_switch("third");
    r.call(1000);
    assert_eq!(
        r.sums(),
        counted(&[("first", 11), ("second", 100), ("third", 1000)])
    );
}

/// A helper agent of the open round can begin while a queued prompt is answered. An answer without tokens is that of a prompt that has not run,
/// so the helper is not taken for the run of that prompt.
#[test]
fn i894_a_helper_begun_beside_an_empty_answer_does_not_end_the_open_round() {
    let mut r = Rounds::new("i894-empty");
    r.line("start", 2, "b");
    r.rec.note_switch("second");
    r.rec.note_prompt();
    r.line("start", 3, "helper");
    r.rec.note_answered(Usage::default());
    r.call(20);
    r.line("end", 2, "b");
    r.line("start", 4, "c");
    r.call(100);
    assert_eq!(r.sums(), counted(&[("first", 21), ("second", 100)]));
}
