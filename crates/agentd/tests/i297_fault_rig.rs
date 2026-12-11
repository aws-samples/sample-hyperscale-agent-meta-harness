//! Issue 297: the failure-mode rig. `fixtures/fault-rig/cases.json` lists the failure modes of the engine, each with how the fake Cline
//! (`FAKE_ACP_CLINE=1`, scripted by `@fake{...}` in the prompt, `crates/ham-e2e/src/fake_cline.rs`) reproduces it and what the harness
//! must say about it. The scorer runs every case through the whole agent in process (`direct_support`: the fake AWS and agentd serving
//! `/invocations`), reads what the run said (the outcome of the summary, the stop shape, the recovery events in order) and compares it with
//! the case. It prints one line per case, `FAULT-RIG <id> <class> expected=<..> got=<..> PASS|FAIL`, and `FAULT-RIG SCORE <passed>/<cases>`.
//!
//! The answer scored today is that of agentd's own stop classification and recovery. A case marked `"expected": "recorded"` holds what
//! today's code does where the right answer is not settled; it fails only when that answer changes, so a change of behaviour is a decision
//! with a reason. The analyzer of the recovery ladder is scored later on the same cases: [`Answer`] is what any reader of a run must name.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use direct_support::{CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::direct::{DirectOutcome, DirectSummary};
use harness_protocol::envelope::EventType;
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The case file, from the repository root.
const CASES: &str = "fixtures/fault-rig/cases.json";

const CLASSES: [&str; 8] = [
    "loop_guard",
    "mistake_limit",
    "give_up_no_changes",
    "validation_error_replay",
    "repeated_timeouts",
    "cut_stream",
    "hung_attempt",
    "provider_503_or_throttle",
];

const NAMED: [&str; 2] = ["dead_engine", "polling_loop"];

/// The words a stop shape can have (`agentd::direct::engine_stop::Shape::word`).
const SHAPES: [&str; 3] = ["loop-guard", "mistake-limit", "unexplained"];

/// What a reader of a run names about one failure: the outcome word, the stop shape where the engine stopped itself, and the recovery the
/// run's events show, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Answer {
    outcome: String,
    shape: Option<String>,
    recovery: Vec<String>,
}

impl Answer {
    fn from_json(id: &str, v: &Value) -> Self {
        Self {
            outcome: v["outcome"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: no expect.outcome"))
                .to_string(),
            shape: v["shape"].as_str().map(String::from),
            recovery: v["recovery"]
                .as_array()
                .unwrap_or_else(|| panic!("{id}: no expect.recovery list"))
                .iter()
                .map(|w| w.as_str().unwrap().to_string())
                .collect(),
        }
    }

    /// One word with no space, for the case's line.
    fn line(&self) -> String {
        format!(
            "outcome={};shape={};recovery={}",
            self.outcome,
            self.shape.as_deref().unwrap_or("-"),
            if self.recovery.is_empty() {
                "-".to_string()
            } else {
                self.recovery.join(",")
            }
        )
    }
}

struct Case {
    id: String,
    class: String,
    fake: Value,
    env: Vec<(&'static str, String)>,
    settings: Value,
    recorded: bool,
    expect: Answer,
    /// What proves the fault happened: a line of the fake engine's own log that must be there, the least number of tool calls the
    /// summary counts, and the least number of distinct tool-call titles the run's tool summaries show (the varied polling loop).
    trigger_log: Option<String>,
    trigger_calls: Option<u64>,
    trigger_distinct: Option<u64>,
}

fn cases() -> Vec<Case> {
    let path = common::repo_root().join(CASES);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let doc: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{CASES}: {e}"));
    if let Err(why) = members_known(&doc) {
        panic!("{CASES}: {why}");
    }
    doc["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("{CASES}: no array `cases`"))
        .iter()
        .map(|c| {
            let id = c["id"].as_str().unwrap().to_string();
            let expected = c["expected"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: no `expected`"));
            assert!(
                matches!(expected, "settled" | "recorded"),
                "{id}: `expected` is settled or recorded, not {expected:?}"
            );
            // The fake engine's variables of the case (`FAKE_ACP_*`); the rig's wrapper exports them before it starts the engine.
            let env = c["env"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            assert!(
                                k.starts_with("FAKE_ACP_"),
                                "{id}: {k} is no variable of the fake engine"
                            );
                            let key: &'static str = Box::leak(k.clone().into_boxed_str());
                            (key, v.as_str().unwrap().to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            Case {
                class: c["class"].as_str().unwrap().to_string(),
                fake: c["fake"].clone(),
                env,
                settings: c["settings"].clone(),
                recorded: expected == "recorded",
                expect: Answer::from_json(&id, &c["expect"]),
                trigger_log: c["trigger"]["log"].as_str().map(String::from),
                trigger_calls: c["trigger"]["tool_calls"].as_u64(),
                trigger_distinct: c["trigger"]["distinct_titles"].as_u64(),
                id,
            }
        })
        .collect()
}

/// The configuration of every case: the waits of the ladder are milliseconds and the questions get no window (`input_wait_s` stays unset).
/// `tool_idle_s` is the stage's tool-idle limit when the case sets one (agentd's own setting, `AGENTD_DIRECT_TOOL_IDLE_S`). No limit of
/// agentd is lengthened.
fn quick(tool_idle_s: Option<u64>) -> Option<CfgEdit> {
    Some(Box::new(move |c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.engine_stop_resumes = 1;
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_wait_cap = Duration::from_millis(200);
        c.direct.failover_probe = false;
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
        if tool_idle_s.is_some() {
            c.direct.tool_idle_s = tool_idle_s;
        }
    }))
}

/// The recovery the run's events show, in order: a retry after a provider failure (`retry:<class>`), a resume after the engine stopped
/// itself (`resume:<hint>`), a fresh session (`fresh-session:<reason>`), a switch of route or model (`switch`) and a question to the
/// person (`question:<reason>`).
fn recovery(d: &Direct) -> Vec<String> {
    let word = |v: &Value, k: &str| v[k].as_str().unwrap_or("-").to_string();
    let mut out = Vec::new();
    for (t, v) in d.aws.events() {
        if t != EventType::TurnProgress {
            continue;
        }
        match v["kind"].as_str() {
            Some("provider-retry") => out.push(format!("retry:{}", word(&v, "class"))),
            Some("engine-stop") => out.push(format!("resume:{}", word(&v, "hint"))),
            Some("new-session") => out.push(format!("fresh-session:{}", word(&v, "reason"))),
            Some("provider-switch") => out.push("switch".to_string()),
            Some("needs-input") => out.push(format!("question:{}", word(&v, "reason"))),
            _ => {}
        }
    }
    out
}

/// How many different titles the run's `tool.summary` events name.
fn distinct_titles(d: &Direct) -> usize {
    d.aws
        .events()
        .iter()
        .filter(|(t, _)| *t == EventType::ToolSummary)
        .filter_map(|(_, v)| v["title"].as_str().map(String::from))
        .collect::<BTreeSet<_>>()
        .len()
}

fn answer_of(d: &Direct, s: &DirectSummary) -> Answer {
    let shape = s
        .fault_hint
        .as_ref()
        .and_then(|h| h.code.clone())
        .filter(|w| SHAPES.contains(&w.as_str()));
    Answer {
        outcome: s.outcome.as_str().to_string(),
        shape,
        recovery: recovery(d),
    }
}

/// Runs one case through the whole agent; returns what the run said, the summary, the fake engine's own lines (for a failure's message) and
/// the number of distinct tool-call titles of the run.
async fn run_case(c: &Case) -> (Answer, DirectSummary, String, usize) {
    let mut engine_env = vec![("FAKE_ACP_CLINE", "1".to_string())];
    engine_env.extend(c.env.iter().cloned());
    let num = |k: &str| c.settings.get(k).and_then(Value::as_u64);
    let d = Direct::start(Opts {
        prompt: format!("{PROMPT}@fake{}", c.fake),
        engine_env,
        timeout_s: num("timeout_s").map_or(120, |n| u32::try_from(n).unwrap()),
        provider_silence_s: num("provider_silence_s").map(|n| u32::try_from(n).unwrap()),
        edit_cfg: quick(num("tool_idle_s")),
        snapshot_every_s: Some(0),
        host_plugin_dir: Some(common::scratch("no-plugins")),
        host_gitleaks: Some(None),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    d.wait_healthy().await;
    let s = d.summary();
    let own: Vec<String> = d
        .fake_engine_log()
        .lines()
        .filter(|l| !l.starts_with("in ") && !l.starts_with("out "))
        .map(String::from)
        .collect();
    (answer_of(&d, &s), s, own.join("\n"), distinct_titles(&d))
}

/// `None` when the run shows the case's trigger; else what is missing.
fn trigger_absent(c: &Case, s: &DirectSummary, log: &str, distinct: usize) -> Option<String> {
    if let Some(line) = &c.trigger_log
        && !log.lines().any(|l| l.contains(line.as_str()))
    {
        return Some(format!("the fake engine logged no line with {line:?}"));
    }
    if let Some(n) = c.trigger_calls
        && s.tool_calls < n
    {
        return Some(format!(
            "the summary counts {} tool calls, fewer than {n}",
            s.tool_calls
        ));
    }
    if let Some(n) = c.trigger_distinct
        && (distinct as u64) < n
    {
        return Some(format!(
            "the run's tool summaries show {distinct} distinct titles, fewer than {n}"
        ));
    }
    None
}

/// The members a case may have, and the members of its `settings` and its `trigger` (`fixtures/fault-rig/AGENTS.md`). A member the rig does not
/// read would be dropped without a word: a misspelled `settings` left the hung case on the run's default deadline of 120 s.
const CASE_MEMBERS: [&str; 10] = [
    "id", "class", "what", "fake", "env", "settings", "trigger", "expected", "why", "expect",
];
const SETTINGS_MEMBERS: [&str; 3] = ["timeout_s", "provider_silence_s", "tool_idle_s"];
const TRIGGER_MEMBERS: [&str; 3] = ["log", "tool_calls", "distinct_titles"];
const EXPECT_MEMBERS: [&str; 3] = ["outcome", "shape", "recovery"];
/// The members of `@fake{...}` the fake Cline reads (`crates/ham-e2e/src/fake_cline.rs`, its table), for a case's `fake`,
/// and those of one entry of its `calls`.
const FAKE_MEMBERS: [&str; 16] = [
    "work_ms",
    "say",
    "write",
    "tool",
    "stream",
    "edit",
    "ignore_cancel",
    "queued_reply",
    "die_ms",
    "fail_times",
    "gen",
    "cancel_reply_ms",
    "calls",
    "stop",
    "error",
    "repeat",
];
const CALL_MEMBERS: [&str; 7] = [
    "title", "kind", "status", "times", "vary", "step_ms", "hang",
];

/// The names of `v`'s members that are not in `known`; a value that is not an object has none (a missing member is checked where it is read).
fn unknown_members(v: &Value, known: &[&str]) -> Vec<String> {
    v.as_object()
        .map(|m| {
            m.keys()
                .filter(|k| !known.contains(&k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Every case of `doc` names only members the rig reads, and its `settings` hold whole numbers.
fn members_known(doc: &Value) -> Result<(), String> {
    for c in doc["cases"].as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("?");
        let calls = c["fake"]["calls"].as_array().cloned().unwrap_or_default();
        let mut parts: Vec<(String, &Value, &[&str])> = vec![
            ("the case".into(), c, &CASE_MEMBERS[..]),
            ("settings".into(), &c["settings"], &SETTINGS_MEMBERS[..]),
            ("trigger".into(), &c["trigger"], &TRIGGER_MEMBERS[..]),
            ("expect".into(), &c["expect"], &EXPECT_MEMBERS[..]),
            ("fake".into(), &c["fake"], &FAKE_MEMBERS[..]),
        ];
        for (i, call) in calls.iter().enumerate() {
            parts.push((format!("fake.calls[{i}]"), call, &CALL_MEMBERS[..]));
        }
        for (part, v, known) in parts {
            let unknown = unknown_members(v, known);
            if !unknown.is_empty() {
                return Err(format!(
                    "{id}: {part} has members the rig does not read: {unknown:?}"
                ));
            }
        }
        if let Some(m) = c["settings"].as_object()
            && let Some((k, _)) = m.iter().find(|(_, v)| v.as_u64().is_none())
        {
            return Err(format!("{id}: settings.{k} is no whole number"));
        }
    }
    Ok(())
}

/// The reader of the case file refuses a member it does not read, in a case and in its `settings`, `trigger`, `expect`, `fake` and each entry
/// of `fake.calls`.
#[test]
fn i297_a_member_the_rig_does_not_read_is_refused() {
    let path = common::repo_root().join(CASES);
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(members_known(&doc), Ok(()), "the committed case file");
    let mut bad = doc.clone();
    let hung = bad["cases"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|c| c["settings"].is_object())
        .expect("a case with settings");
    let settings = hung.as_object_mut().unwrap().remove("settings").unwrap();
    hung["setting"] = settings;
    assert!(
        members_known(&bad).unwrap_err().contains("[\"setting\"]"),
        "a misspelled settings member"
    );
    for (part, key) in [
        ("settings", "tool_idle"),
        ("trigger", "logs"),
        ("expect", "shapes"),
    ] {
        let mut bad = doc.clone();
        let c = &mut bad["cases"][0];
        if !c[part].is_object() {
            c[part] = serde_json::json!({});
        }
        c[part][key] = serde_json::json!(1);
        let err = members_known(&bad).unwrap_err();
        assert!(err.contains(part) && err.contains(key), "{err}");
    }
    let mut bad = doc.clone();
    bad["cases"][0]["settings"] = serde_json::json!({"tool_idle_s": "2"});
    assert!(
        members_known(&bad)
            .unwrap_err()
            .contains("settings.tool_idle_s")
    );
    // Issue 297: the script of the fake (`fake`) and each entry of its `calls`: a member the fake Cline does not read
    // (`fake_cline.rs`, its table of `@fake{...}` members) would be dropped without a word, as a misspelled `settings` was.
    let mut bad = doc.clone();
    bad["cases"][0]["fake"]["die_after_ms"] = serde_json::json!(300);
    let err = members_known(&bad).unwrap_err();
    assert!(
        err.contains("fake") && err.contains("die_after_ms"),
        "{err}"
    );
    let mut bad = doc;
    let with_calls = bad["cases"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|c| c["fake"]["calls"].is_array())
        .expect("a case with calls");
    with_calls["fake"]["calls"][0]["hangs"] = serde_json::json!(true);
    let err = members_known(&bad).unwrap_err();
    assert!(
        err.contains("fake.calls[0]") && err.contains("hangs"),
        "{err}"
    );
}

/// The case file names at least the eight failure classes and the two named cases, each case once, every class is one of those, every
/// expectation is complete, and the first two cases are the dead engine and the varied polling loop.
#[test]
fn i297_the_case_file_covers_the_eight_classes_and_the_two_named_cases() {
    let all = cases();
    let classes: BTreeSet<&str> = all.iter().map(|c| c.class.as_str()).collect();
    for want in CLASSES.iter().chain(NAMED.iter()) {
        assert!(
            classes.contains(want),
            "no case of the class {want}: {classes:?}"
        );
    }
    for c in &all {
        assert!(
            CLASSES.contains(&c.class.as_str()) || NAMED.contains(&c.class.as_str()),
            "{}: the class {} is none of the eight and none of the named cases",
            c.id,
            c.class
        );
        assert!(
            DirectOutcome::ALL
                .iter()
                .any(|o| o.as_str() == c.expect.outcome),
            "{}: {} is no outcome word",
            c.id,
            c.expect.outcome
        );
        if let Some(s) = &c.expect.shape {
            assert!(
                SHAPES.contains(&s.as_str()),
                "{}: {s} is no shape word",
                c.id
            );
        }
        assert!(
            c.fake.is_object(),
            "{}: `fake` is the object of @fake{{...}}",
            c.id
        );
        assert!(
            c.id.starts_with("i297_"),
            "{}: a case id starts with i297_",
            c.id
        );
        assert!(
            c.trigger_log.is_some() || c.trigger_calls.is_some() || c.trigger_distinct.is_some(),
            "{}: a case names its trigger (`trigger.log`, `trigger.tool_calls` or `trigger.distinct_titles`)",
            c.id
        );
    }
    let ids: BTreeSet<&str> = all.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids.len(), all.len(), "a case id is used twice");
    assert_eq!(
        all[0].class, "dead_engine",
        "the first case is the dead engine"
    );
    assert_eq!(
        all[1].class, "polling_loop",
        "the second case is the varied polling loop"
    );
}

/// Runs every case through agentd with the fake engine and scores it: one line per case and the score. A settled case that does not match
/// fails the test; a recorded case fails when today's answer changed.
#[tokio::test(flavor = "multi_thread")]
async fn i297_the_rig_scores_every_case() {
    let all = cases();
    let mut passed = 0;
    let mut failures = Vec::new();
    for c in &all {
        let t0 = Instant::now();
        let (got, s, log, distinct) = run_case(c).await;
        let trigger = trigger_absent(c, &s, &log, distinct);
        let ok = got == c.expect && trigger.is_none();
        println!(
            "FAULT-RIG {} {} expected={}{} got={} {} ({:.1} s)",
            c.id,
            c.class,
            if c.recorded { "recorded:" } else { "" },
            c.expect.line(),
            got.line(),
            if ok { "PASS" } else { "FAIL" },
            t0.elapsed().as_secs_f64()
        );
        if ok {
            passed += 1;
        } else {
            failures.push(format!(
                "{}{}: expected {} got {}{}\nsummary: outcome {:?}, detail {:?}, attempts {:?}, fresh sessions {:?}\nengine log:\n{log}",
                c.id,
                if c.recorded { " (recorded: today's answer changed)" } else { "" },
                c.expect.line(),
                got.line(),
                trigger.map_or(String::new(), |t| format!("\nTRIGGER ABSENT: {t}")),
                s.outcome,
                s.detail,
                s.attempts,
                s.fresh_sessions,
            ));
        }
    }
    println!("FAULT-RIG SCORE {passed}/{}", all.len());
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
