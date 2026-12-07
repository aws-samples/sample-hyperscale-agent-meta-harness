//! The worker notes the start of a follow-up round of the engine's own, beside the end it notes already. When the goal
//! module first reads the start line of such a round in the observer's rounds log, the worker's log gets one line with the
//! round's number, the engine's own time of the start as the log gives it and the worker's clock at the read, both in
//! milliseconds since the epoch:
//! `direct turn goal loop round <n> started by the engine itself: engine time <t> ms, seen at <ms> ms`.
//!
//! Which starts are the engine's own is told by the count of the prompts the driver began in the engine process that runs
//! now: the observer numbers the runs of one engine process from 1 and every prompt starts at most one run, so a start
//! numbered above the count is a run no prompt started. The module counts from what it is shown: a begun prompt adds one, a
//! restart of the engine process starts the count and the numbers anew. The limit of that count is held here too.
//!
//! The rule is tested on its own, without a clock; a whole run of the worker with the scripted engine holds the line in the
//! worker's log against the observer's own file. The line is a note: no event and no decision follows from it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::rounds::{
    OwnStarts, RoundLine, RoundStart, RoundsReader, own_start_line, parse_start,
};
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, EngineStop, Event, Hooks, PromptSent};
use common::{plugin_folder, scratch};
use direct_support::{Direct, Opts, PROMPT};
use harness_protocol::runtime::TurnOutcome;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn start(n: u64, t_ms: u64) -> RoundStart {
    RoundStart {
        n,
        t_ms: Some(t_ms),
    }
}

/// The starts with one prompt begun: the user's first prompt.
fn one_prompt_begun() -> OwnStarts {
    let mut own = OwnStarts::default();
    own.prompt_begun();
    own
}

// ---- the rule ------------------------------------------------------------------------------------------------------------------------

#[test]
fn b997_the_start_of_a_follow_up_round_of_the_engines_own_is_noted_once() {
    let mut own = one_prompt_begun();
    // the run of the first prompt, then nothing new, then the engine goes on by itself
    assert!(own.take(&[start(1, 1_000)]).is_empty());
    assert!(own.take(&[]).is_empty());
    assert_eq!(own.take(&[start(2, 1_250)]), [start(2, 1_250)]);
    // a later look that meets the same number again notes nothing: once for a round
    assert!(own.take(&[start(2, 1_250)]).is_empty());
    assert!(own.take(&[start(2, 9_999)]).is_empty());
    assert_eq!(own.take(&[start(3, 2_000)]), [start(3, 2_000)]);
}

#[test]
fn b997_two_start_lines_read_in_one_look_are_noted_each_once_in_the_order_read() {
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 1_000), start(2, 1_250), start(3, 1_900)]),
        [start(2, 1_250), start(3, 1_900)]
    );
    assert_eq!(
        own.take(&[start(3, 1_900), start(4, 2_500)]),
        [start(4, 2_500)]
    );
}

#[test]
fn b997_the_run_of_a_prompt_of_the_drivers_own_is_not_noted() {
    // one begun prompt: its run is numbered 1
    let mut own = one_prompt_begun();
    assert!(own.take(&[start(1, 1_000)]).is_empty());
    // the retry ladder resumed the first prompt: two prompts are begun, and each may have started one run
    let mut own = one_prompt_begun();
    own.prompt_begun();
    assert!(own.take(&[start(1, 1_000), start(2, 1_500)]).is_empty());
    assert_eq!(own.take(&[start(3, 2_000)]), [start(3, 2_000)]);
    // a prompt that was begun after a start was read does not take the note back, and a number is never noted twice
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 1_000), start(2, 1_500)]),
        [start(2, 1_500)]
    );
    own.prompt_begun();
    assert!(own.take(&[start(2, 1_500)]).is_empty());
    // no prompt shown yet reads as one: the first run of an engine process is never a round of its own
    let mut own = OwnStarts::default();
    assert!(own.take(&[start(1, 1_000)]).is_empty());
    assert_eq!(own.take(&[start(2, 1_500)]), [start(2, 1_500)]);
}

#[test]
fn b997_a_fresh_session_that_started_the_engine_anew_counts_and_numbers_from_one_again() {
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 1_000), start(2, 1_250), start(3, 1_900)]),
        [start(2, 1_250), start(3, 1_900)]
    );
    // the engine process is started anew, and the first prompt of the fresh session is begun in it
    own.engine_restarted();
    own.prompt_begun();
    // its run is numbered 1 again: a run of the driver's own
    assert!(own.take(&[start(1, 5_000)]).is_empty());
    // the new process goes on by itself: its round 2 is noted, though a round 2 and a round 3 of the process before were
    assert_eq!(own.take(&[start(2, 5_400)]), [start(2, 5_400)]);
    assert_eq!(own.take(&[start(3, 5_900)]), [start(3, 5_900)]);
}

/// THE LIMIT of the count (the lead's ruling 255 (c) for the question about an open round, and the same here): after rounds
/// of the engine's own in one engine process the count is too low. A fresh session that keeps the process, or any later
/// prompt of the driver in that process, begins a prompt whose run is numbered above the count, and its start is noted as a
/// round of the engine's own. The line cannot tell the two apart.
#[test]
fn b997_the_limit_after_rounds_of_the_engines_own_a_later_prompts_run_is_numbered_above_the_count()
{
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 1_000), start(2, 1_250), start(3, 1_900)]),
        [start(2, 1_250), start(3, 1_900)]
    );
    // a fresh session in the same engine process: no restart is shown, one more prompt is begun (two in all)
    own.prompt_begun();
    // its run is numbered 4, above the count of 2
    assert_eq!(own.take(&[start(4, 6_000)]), [start(4, 6_000)]);
}

/// The goal module counts from what it is shown: every begun prompt adds one, and a restart of the engine process starts the
/// count and the numbers anew. An engine process that was reaped at the run's end, and any other event, changes nothing.
#[test]
fn b997_the_module_counts_the_prompts_it_is_shown_and_starts_anew_when_the_engine_is_started_anew()
{
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    assert_eq!(goal.own_starts(), OwnStarts::default());
    let sent = |no: u32| {
        goal.on_event(&Event::PromptSent(PromptSent {
            no,
            session_id: "s-1",
            text: "Add percent_change with tests",
            origin: None,
        }));
    };
    sent(1);
    assert_eq!(goal.own_starts(), one_prompt_begun());
    sent(2);
    let mut two = one_prompt_begun();
    two.prompt_begun();
    assert_eq!(goal.own_starts(), two);
    goal.on_event(&Event::EngineStopped(EngineStop::Reaped));
    goal.on_event(&Event::RunEnded);
    assert_eq!(goal.own_starts(), two);
    goal.on_event(&Event::EngineStopped(EngineStop::Restarted));
    assert_eq!(goal.own_starts(), OwnStarts::default());
    sent(3);
    assert_eq!(goal.own_starts(), one_prompt_begun());
}

// ---- the line and the read of a start line -------------------------------------------------------------------------------------------

#[test]
fn b997_the_line_holds_the_rounds_number_the_engines_time_and_the_workers_time_and_nothing_else() {
    assert_eq!(
        own_start_line(&start(2, 1_764_512_345_678), 1_764_512_345_702),
        "direct turn goal loop round 2 started by the engine itself: engine time 1764512345678 ms, seen at 1764512345702 ms"
    );
    assert_eq!(
        own_start_line(&RoundStart { n: 17, t_ms: None }, 1_764_512_345_702),
        "direct turn goal loop round 17 started by the engine itself: engine time unknown, seen at 1764512345702 ms"
    );
}

#[test]
fn b997_a_start_line_gives_its_number_and_its_time_when_that_is_a_whole_number() {
    assert_eq!(
        parse_start(r#"{"ev":"start","n":2,"t":1764512345678}"#),
        Some(start(2, 1_764_512_345_678))
    );
    // the file is the engine user's to write: a time that is no whole number is no time, and nothing of it is kept
    for line in [
        r#"{"ev":"start","n":2}"#,
        r#"{"ev":"start","n":2,"t":"1764512345678"}"#,
        r#"{"ev":"start","n":2,"t":-5}"#,
        r#"{"ev":"start","n":2,"t":1.5}"#,
        r#"{"ev":"start","n":2,"t":null}"#,
        r#"{"ev":"start","n":2,"t":{"a":"text"}}"#,
    ] {
        assert_eq!(
            parse_start(line),
            Some(RoundStart { n: 2, t_ms: None }),
            "{line}"
        );
    }
    // no start line
    for line in [
        r#"{"ev":"end","n":2,"t":1764512345678,"status":"completed"}"#,
        r#"{"ev":"start","t":1764512345678}"#,
        r#"{"ev":"start","n":"2","t":1764512345678}"#,
        r#"{"n":2,"t":1764512345678}"#,
        "start 2",
        "",
    ] {
        assert_eq!(parse_start(line), None, "{line}");
    }
}

#[test]
fn b997_a_read_of_the_rounds_log_hands_back_its_start_lines_with_their_times_in_the_order_read() {
    let dir = scratch("b997-starts");
    let path = dir.join("rounds.jsonl");
    std::fs::write(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200,"status":"completed","iterations":1}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
            "not a line of the log\n",
            r#"{"ev":"start","n":3}"#,
            "\n",
        ),
    )
    .unwrap();
    let mut reader = RoundsReader::new(path.clone());
    let polled = reader.poll();
    assert_eq!(
        polled.starts,
        [
            start(1, 1_000),
            start(2, 1_250),
            RoundStart { n: 3, t_ms: None }
        ]
    );
    // the round lines are what they were
    assert_eq!(polled.lines.len(), 4);
    assert_eq!(polled.lines[0], RoundLine::Start { n: 1 });
    assert_eq!(polled.lines[2], RoundLine::Start { n: 2 });
    assert_eq!(polled.lines[3], RoundLine::Start { n: 3 });
    assert_eq!(polled.bad_lines, 1);
    // nothing new: no start twice
    assert!(reader.poll().starts.is_empty());
    // a start line whose end is not written yet is no start yet
    let mut all = std::fs::read(&path).unwrap();
    all.extend_from_slice(br#"{"ev":"start","n":4,"t":20"#);
    std::fs::write(&path, &all).unwrap();
    assert!(reader.poll().starts.is_empty());
    all.extend_from_slice(b"00}\n");
    std::fs::write(&path, &all).unwrap();
    assert_eq!(reader.poll().starts, [start(4, 2_000)]);
}

// ---- a whole run of the worker -------------------------------------------------------------------------------------------------------

/// A plugin folder like the image's and times short enough to run in seconds (the settings of `direct_goal.rs`).
fn settings() -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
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

/// The number, the engine's time and the worker's time of a line of a round's start; `None` for any other line. Both times
/// are 13 digits: milliseconds since the epoch.
fn parse_started(line: &str) -> Option<(u64, u64, u64)> {
    let rest = line.strip_prefix("direct turn goal loop round ")?;
    let (n, rest) = rest.split_once(" started by the engine itself: engine time ")?;
    let (t, rest) = rest.split_once(" ms, seen at ")?;
    let seen = rest.strip_suffix(" ms")?;
    let ms = |s: &str| {
        (s.len() == 13 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u64>().ok())?
    };
    Some((n.parse().ok()?, ms(t)?, ms(seen)?))
}

/// A real run of the worker with the scripted engine process, whose stand-in for the goal plugin goes on by itself after the
/// first answer and whose observer writes the rounds log. The driver begins one prompt, so every run numbered 2 or more is a
/// round of the engine's own. The worker's log holds one line for the start of round 2, with the time the observer wrote for
/// it, and no line for the run of the user's prompt.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_real_run_logs_the_start_of_the_engines_follow_up_round_with_the_engines_time_and_its_own()
 {
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let before = now_ms();
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let after = now_ms();
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(
        d.prompts_received(),
        [PROMPT.to_string()],
        "the driver began more than one prompt: the test's count does not hold"
    );
    // the observer's own file: the start lines with their numbers and times
    let file: Vec<Value> = std::fs::read_to_string(
        d.agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
    )
    .unwrap()
    .lines()
    .map(|l| serde_json::from_str(l).unwrap())
    .collect();
    let starts: BTreeMap<u64, u64> = file
        .iter()
        .filter(|v| v["ev"] == "start")
        .map(|v| (v["n"].as_u64().unwrap(), v["t"].as_u64().unwrap()))
        .collect();
    assert!(
        starts.contains_key(&2),
        "the engine started no round of its own: the test proves nothing: {file:?}"
    );
    let lines: Vec<String> = d
        .log
        .lines()
        .into_iter()
        .filter(|l| l.contains("started by the engine itself"))
        .collect();
    let noted: Vec<(u64, u64, u64)> = lines
        .iter()
        .map(|l| parse_started(l).unwrap_or_else(|| panic!("not the line's form: {l}")))
        .collect();
    // round 2 is noted; the run of the user's prompt is not; no round twice; in the order of the numbers
    assert_eq!(noted.first().map(|n| n.0), Some(2), "{lines:?}");
    assert!(
        noted.windows(2).all(|w| w[0].0 < w[1].0),
        "a round is noted twice or out of order: {lines:?}"
    );
    for (n, t, seen) in &noted {
        // the engine's own time of the start, as its log gives it
        assert_eq!(starts.get(n), Some(t), "{lines:?}\n{file:?}");
        // the worker's clock at its read: after the engine wrote the line, inside this run
        assert!(t <= seen && before <= *seen && *seen <= after, "{lines:?}");
    }
    // the note of a round's end stands beside it, as before
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn goal loop round: Goal loop: ")),
        "{:?}",
        d.log.lines()
    );
}
