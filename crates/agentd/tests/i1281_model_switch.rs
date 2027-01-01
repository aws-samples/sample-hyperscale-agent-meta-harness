//! Issue 1281: a user switches a working run's model with a message, and a run with an approved model list uses no model outside it.
//!
//! The fake engine of `direct_messages_world` (`FAKE_ACP_CLINE=1`) and the real message module. The control plane hands agentd the request
//! as a `switchModel` control beside the message (`PendingControl::SwitchModel`, what control-api puts when the message names a model): the
//! next turn runs on that model, summary.json and the `provider-switch` event record the switch with the class `requested`, and the model
//! is the run's preferred route from then on. With an approved list (`allowedModels`), a requested model outside it is refused in one
//! sentence that names the model and the list, and the ladder never moves to a route outside it. Without a list and without a request the
//! run is the run of before.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{MemoryStore, Mode, State};
use direct_messages_world::*;
use direct_support::{Direct, MODEL, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{DirectModelSpec, DirectOutcome};
use harness_protocol::envelope::EventType;
use harness_protocol::model_choice::{REQUESTED_CLASS, not_allowed_sentence};
use std::time::Duration;

const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn spec(id: &str) -> DirectModelSpec {
    DirectModelSpec {
        id: id.into(),
        region: "us-east-1".into(),
        protocol: harness_protocol::common::Protocol::Converse,
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
        default_reasoning_effort: None,
    }
}

fn cfg() -> Option<direct_support::CfgEdit> {
    Some(Box::new(|c: &mut agentd::config::Config| {
        c.direct.provider_retries = 3;
        c.direct.engine_stop_resumes = 1;
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_wait_cap = Duration::from_millis(200);
        c.direct.failover_probe = false;
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
    }))
}

/// A world whose run has the routes `routes` after the user's model, and the approved list `allowed` (empty: none).
async fn world(prompt: &str, routes: &[&str], allowed: Vec<&'static str>) -> World {
    let d = Direct::start(Opts {
        prompt: prompt.to_string(),
        engine_env: env(&[]),
        edit_cfg: cfg(),
        timeout_s: 120,
        failover: routes.iter().map(|r| spec(r)).collect(),
        allowed_models: allowed,
        ..Opts::default()
    })
    .await;
    World::around(d, MemoryStore::new(), quick(), &pid_dir())
}

fn progress_of(w: &World, kind: &str) -> Vec<serde_json::Value> {
    w.d.events_of(EventType::TurnProgress)
        .into_iter()
        .filter(|v| v["kind"] == kind)
        .collect()
}

/// The message `id` asks for `model`: the control plane hands out the switch with the message, in one events response.
async fn ask_for(w: &World, id: &str, text: &str, model: &str) {
    w.until("the run's controls", 20, |w| w.canceller.ready())
        .await;
    w.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: id.into(),
        model: model.into(),
    }]);
    w.send(id, text, Mode::Next).await;
}

/// The model the engine was on when it got each prompt: `session/new` names the first, every `session/set_config_option` the next.
fn models_per_prompt(w: &World) -> Vec<String> {
    let mut on = MODEL.to_string();
    let mut out = Vec::new();
    for l in w.log().lines() {
        let Some(j) = l.strip_prefix("in ") else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(j) else {
            continue;
        };
        if v["method"] == "session/set_config_option" {
            on = v["params"]["value"].as_str().unwrap().to_string();
        } else if v["method"] == "session/prompt" {
            out.push(on.clone());
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn i1281_a_message_that_asks_for_another_model_makes_the_next_turn_run_on_it_and_the_switch_is_recorded()
 {
    let w = world(
        &directive(r#"{"work_ms": 1200}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    ask_for(
        &w,
        "m1",
        r#"go on on Sonnet @fake{"say": "ON-SONNET"}"#,
        SONNET,
    )
    .await;
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(w.d.prompts_received().len(), 2, "{resp:?}");
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, SONNET],
        "the next turn, the one the message starts, runs on the model it asked for:\n{}",
        w.log()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].from, MODEL);
    assert_eq!(s.switches[0].to, SONNET);
    assert_eq!(s.switches[0].class, REQUESTED_CLASS);
    assert_eq!(s.final_model.as_deref(), Some(SONNET));
    let events = progress_of(&w, "provider-switch");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["to"], SONNET);
    assert_eq!(events[0]["class"], REQUESTED_CLASS);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1281_a_requested_model_outside_the_approved_list_is_refused_in_one_sentence_and_the_run_stays_on_its_model()
 {
    let w = world(
        &directive(r#"{"work_ms": 1200}"#),
        &[OPUS_GLOBAL, SOL],
        vec![MODEL],
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    ask_for(&w, "m1", r#"try Sol @fake{"say": "STILL-OPUS"}"#, SOL).await;
    let resp = run.await.unwrap();
    assert_eq!(models_per_prompt(&w), [MODEL, MODEL], "{}", w.log());
    let s = w.d.summary();
    assert!(s.switches.is_empty(), "{:?}", s.switches);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    let sentence = not_allowed_sentence(SOL, &[MODEL.to_string()]);
    let said = progress_of(&w, "notify");
    assert!(
        said.iter().any(|v| v["detail"] == sentence.as_str()),
        "the user is told in one sentence that names the model and the list: {said:?}"
    );
    // The message itself still reaches the engine: only the switch is refused.
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
}

/// A run of the scripted scenario `provider_down_then_done` (the provider is down for the user's model, then the work is done) with the
/// routes `routes` after the user's model and the approved list `allowed`.
async fn ladder_run(routes: &[&str], allowed: Vec<&'static str>) -> Direct {
    let d = Direct::start(Opts {
        scenario: "provider_down_then_done",
        edit_cfg: cfg(),
        failover: routes.iter().map(|r| spec(r)).collect(),
        allowed_models: allowed,
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        harness_protocol::runtime::TurnOutcome::Completed,
        "{resp:?}"
    );
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn i1281_the_ladder_never_moves_to_a_route_outside_the_approved_list() {
    // The resumes on the user's model fail: the ladder moves on. The list approves Opus (its other route too) and not Sol, so the run goes
    // to Opus's global route and never to Sol.
    let d = ladder_run(&[SOL, OPUS_GLOBAL], vec![MODEL]).await;
    let asked = d.model_switches();
    assert!(
        !asked.iter().any(|m| m == SOL),
        "no switch to a model outside the list: {asked:?}"
    );
    assert_eq!(asked, [OPUS_GLOBAL]);
    let s = d.summary();
    assert_eq!(
        s.failover.as_ref().unwrap().routes,
        2,
        "Sol is no route of the run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1281_without_a_list_and_without_a_request_the_ladder_keeps_its_order() {
    // The guard of the base: the same failures with no list go to the first route of the request's order, as before.
    let d = ladder_run(&[SOL, OPUS_GLOBAL], Vec::new()).await;
    assert_eq!(d.model_switches().first().map(String::as_str), Some(SOL));
    let s = d.summary();
    assert_eq!(s.failover.as_ref().unwrap().routes, 3);
    assert!(
        s.switches.iter().all(|x| x.class != REQUESTED_CLASS),
        "{:?}",
        s.switches
    );
}

// ---- second review of issue 1281, finding 1: a switch goes with the prompt of its own message and with no other ----------------------

/// The events answer that hands out a message's notice can come before the one that hands out its switch, if a switch is ever stored
/// after its message (control-api stores it first, and a failed put stores no message; agentd does not rely on that). Here one batch holds the notice and not the switch, and the next batch holds the switch before the message's prompt goes
/// out: the message's own prompt runs on the model it asked for.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfix_a_switch_one_batch_behind_its_message_still_runs_that_message_on_the_model()
 {
    let w = world(
        &directive(r#"{"work_ms": 1500}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.until("the run's controls", 20, |w| w.canceller.ready())
        .await;
    w.send(
        "m1",
        r#"go on on Sonnet @fake{"say": "ON-SONNET"}"#,
        Mode::Next,
    )
    .await;
    // The first batch: the notice of the message, and not yet its switch.
    w.canceller.deliver(&notice_controls(&w.store.handout()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The next batch: the switch, and the notice again (it repeats while the message is pending).
    let mut next = vec![PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: SONNET.into(),
    }];
    next.extend(notice_controls(&w.store.handout()));
    w.canceller.deliver(&next);
    assert_eq!(
        w.count("prompt-open"),
        1,
        "the turn ended before the second batch; the test proves nothing:\n{}",
        w.log()
    );
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, SONNET],
        "the turn of the message runs on the model it asked for:\n{}",
        w.log()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].class, REQUESTED_CLASS);
}

/// Two messages wait: the first asks for no model, the second asks for Sonnet. The switch goes with the prompt of the second message and
/// with no other: the first message's turn runs on the run's model, the second's on Sonnet.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfix_a_switch_goes_with_its_own_message_and_not_with_the_message_before_it() {
    let w = world(
        &directive(r#"{"work_ms": 1500}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.send("m1", r#"first @fake{"say": "STILL-OPUS"}"#, Mode::Next)
        .await;
    ask_for(
        &w,
        "m2",
        r#"go on on Sonnet @fake{"say": "ON-SONNET"}"#,
        SONNET,
    )
    .await;
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, MODEL, SONNET],
        "the switch of m2 went with another prompt:\n{}",
        w.log()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 3 }));
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].to, SONNET);
}

/// A message that asks for a model and waits while the run is in a retry wait does not ride the ladder's resume (issue 1233 sends a
/// waiting message with it), because the resume's model is the ladder's: it goes out at the turn end as a prompt of its own, on the model
/// it asked for.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfix_a_message_with_a_switch_does_not_ride_the_resume_of_the_retry_ladder() {
    let d = Direct::start(Opts {
        prompt: directive(r#"{"fail_times": 1, "work_ms": 100}"#),
        engine_env: env(&[]),
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = Duration::from_millis(1500);
            c.direct.failover_probe = false;
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        })),
        timeout_s: 120,
        failover: [OPUS_GLOBAL, SONNET].iter().map(|r| spec(r)).collect(),
        ..Opts::default()
    })
    .await;
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let run = w.run();
    w.pump();
    w.until("the 503 of the task", 20, |w| {
        w.log().lines().any(|l| l.contains("error=503")) && w.count("prompt-open") == 1
    })
    .await;
    let text = r#"go on on Sonnet @fake{"say": "ON-SONNET", "write": {"path": "sonnet.txt", "text": "x"}}"#;
    ask_for(&w, "m1", text, SONNET).await;
    let resp = run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(
        got.last().map(String::as_str),
        Some(text),
        "the message went out as a prompt of its own: {got:?}"
    );
    assert_eq!(
        models_per_prompt(&w).last().map(String::as_str),
        Some(SONNET),
        "the message's own prompt runs on the model it asked for:\n{}",
        w.log()
    );
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert!(
        s.switches
            .iter()
            .any(|x| x.class == REQUESTED_CLASS && x.to == SONNET),
        "{:?}",
        s.switches
    );
}

/// control-api stores the switch before the ledger admits the message, so a message the ledger refuses can leave its switch, and agentd
/// can get it. No notice and no claim of that message ever comes, so the run never switches: the next message, which asks for no model,
/// runs on the run's model.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfix_the_switch_of_a_refused_message_never_switches_the_run() {
    let w = world(
        &directive(r#"{"work_ms": 1200}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.until("the run's controls", 20, |w| w.canceller.ready())
        .await;
    // The switch of message m9, which the ledger refused: it never reaches the store of messages.
    w.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m9".into(),
        model: SONNET.into(),
    }]);
    w.send("m1", r#"go on @fake{"say": "STILL-OPUS"}"#, Mode::Next)
        .await;
    let resp = run.await.unwrap();
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, MODEL],
        "a refused message switched the run:\n{}",
        w.log()
    );
    let s = w.d.summary();
    assert!(s.switches.is_empty(), "{:?}", s.switches);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
}

/// A message that asks for a model and is withdrawn before it is claimed never goes out, so its switch is never made: the next message,
/// which asks for no model, runs on the run's model.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfix_the_switch_of_a_withdrawn_message_never_switches_the_run() {
    let w = world(
        &directive(r#"{"work_ms": 1200}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    ask_for(
        &w,
        "m1",
        r#"go on on Sonnet @fake{"say": "ON-SONNET"}"#,
        SONNET,
    )
    .await;
    w.store.withdraw("m1").unwrap();
    w.send("m2", r#"go on @fake{"say": "STILL-OPUS"}"#, Mode::Next)
        .await;
    let resp = run.await.unwrap();
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, MODEL],
        "a withdrawn message switched the run:\n{}",
        w.log()
    );
    let s = w.d.summary();
    assert!(s.switches.is_empty(), "{:?}", s.switches);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(w.store.state("m1"), Some(State::Withdrawn));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 2 }));
}

/// Review of issue 1281, finding 3: the switch arrives only after the prompt of its own message went out (control-api no longer stores a
/// switch after its message; agentd does not rely on that). That message ran on the run's model, and the late switch never moves a later prompt: the
/// next message, which asks for no model, runs on the run's model too, and no switch is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn dnew_r45bfixfixfix_a_switch_after_its_message_went_out_never_moves_a_later_prompt() {
    let w = world(
        &directive(r#"{"work_ms": 1500}"#),
        &[OPUS_GLOBAL, SONNET],
        Vec::new(),
    )
    .await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.until("the run's controls", 20, |w| w.canceller.ready())
        .await;
    w.send(
        "m1",
        r#"go on on Sonnet @fake{"say": "STILL-OPUS"}"#,
        Mode::Next,
    )
    .await;
    w.until("the prompt of m1 to be open", 20, |w| {
        w.count("prompt-open") == 2
    })
    .await;
    // The switch of m1 comes now, after m1's prompt went out; then a message that asks for no model.
    w.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: SONNET.into(),
    }]);
    w.send("m2", r#"go on @fake{"say": "STILL-OPUS"}"#, Mode::Next)
        .await;
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        models_per_prompt(&w),
        [MODEL, MODEL, MODEL],
        "a late switch moved another message's prompt:\n{}",
        w.log()
    );
    let s = w.d.summary();
    assert!(s.switches.is_empty(), "{:?}", s.switches);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 3 }));
}

/// Issue 1502: the Region of a run is chosen at its start and stays. A switch to a model of another Region that reaches the worker all the same is
/// refused there: the engine is not started again, and the message goes out on the model the run is on.
#[tokio::test(flavor = "multi_thread")]
async fn i1502_a_message_never_moves_the_engine_to_another_region() {
    let mut d = Direct::start(Opts {
        prompt: directive(r#"{"work_ms": 1200}"#),
        engine_env: env(&[]),
        edit_cfg: cfg(),
        timeout_s: 120,
        failover: vec![spec(SONNET)],
        ..Opts::default()
    })
    .await;
    d.req.model.region = "us-west-2".into();
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    ask_for(&w, "m1", r#"go on @fake{"say": "STILL-HERE"}"#, SONNET).await;
    let resp = run.await.unwrap();
    let starts = w.log().matches("\"method\":\"initialize\"").count();
    assert_eq!(starts, 1, "the engine was started again");
    assert_eq!(models_per_prompt(&w), [MODEL, MODEL], "{}", w.log());
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{resp:?}");
    assert!(s.switches.is_empty() && s.fresh_sessions.is_empty());
    let refused = progress_of(&w, "notify");
    let refused = refused.iter().filter(|v| v["reason"] == "model_refused");
    assert_eq!(refused.count(), 1);
}
