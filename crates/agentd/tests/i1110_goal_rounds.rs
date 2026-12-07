//! Issue 1110: the run's summary lists the rounds of the goal loop (`DirectSummary.goalRounds`, protocol 1.73.0).
//!
//! The goal plugin queues its follow-up rounds itself: they have no prompt of the harness and no try in `attempts`. The worker reads every
//! round in the observer's rounds log and the summary lists them, so a reader of the zip sees what ran between two tries:
//!
//! * `RoundsSeen` (pure): each start line opens a round of its engine process (a start numbered 1 opens a process), its end line closes it
//!   with the engine's word and its model calls; times are the engine's own, as RFC 3339; an end whose start was not read stands alone; a
//!   round still open at the end has no end members; at most `MAX_DIRECT_ATTEMPTS`, the first and the last ones, with the count left out; the
//!   collector holds no more than those, however long the log.
//! * The whole agent: the summary of a goal-loop run lists one round for each round the observer's log holds; a run without the loop has none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::rounds::{RoundsReader, RoundsSeen};
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, Hooks};
use common::plugin_folder;
use direct_support::{Direct, Opts};
use harness_protocol::direct::{
    DirectGoalRound, DirectOutcome, MAX_DIRECT_ATTEMPTS, MAX_DIRECT_DETAIL_CHARS,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;

/// The rounds the collector lists after one read of a rounds log that holds `lines`.
fn seen(lines: &[String]) -> RoundsSeen {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rounds.jsonl");
    let mut f = std::fs::File::create(&path).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
    drop(f);
    let mut reader = RoundsReader::new(path);
    let mut s = RoundsSeen::default();
    s.read(&reader.poll());
    s
}

fn start(n: u64, t: u64) -> String {
    format!(r#"{{"ev":"start","n":{n},"t":{t}}}"#)
}

fn end(n: u64, t: u64, status: &str, iterations: u32) -> String {
    serde_json::json!({"ev": "end", "n": n, "t": t, "status": status, "iterations": iterations, "text": "done"}).to_string()
}

/// 2026-12-02T23:47:36Z in milliseconds since the epoch.
const T0: u64 = 1_796_255_256_000;

#[test]
fn i1110_each_round_is_listed_with_the_engines_times_word_and_calls() {
    let s = seen(&[
        start(1, T0),
        end(1, T0 + 1_000, "completed", 4),
        start(2, T0 + 13_000),
        end(2, T0 + 1_676_000, "completed", 17),
    ]);
    let g = s.listed().unwrap();
    assert_eq!(g.left_out, 0);
    assert_eq!(
        g.rounds,
        vec![
            DirectGoalRound {
                process: 1,
                n: 1,
                started_at: Some("2026-12-02T23:47:36Z".into()),
                ended_at: Some("2026-12-02T23:47:37Z".into()),
                status: Some("completed".into()),
                iterations: Some(4),
                changed_files: None,
            },
            DirectGoalRound {
                process: 1,
                n: 2,
                started_at: Some("2026-12-02T23:47:49Z".into()),
                ended_at: Some("2026-12-03T00:15:32Z".into()),
                status: Some("completed".into()),
                iterations: Some(17),
                changed_files: None,
            },
        ]
    );
}

// Protocol 1.75.0: the files the worker counted when it read a round's end line alone go to that round; a read that ended two rounds
// measured the tree once for both, so neither gets a count; a read that ended none gives none.
#[test]
fn i1110_the_files_counted_at_a_read_go_to_the_one_round_that_read_ended() {
    let mut s = seen(&[start(1, T0), end(1, T0 + 1_000, "completed", 4)]);
    s.note_changed(Some(2));
    assert_eq!(s.listed().unwrap().rounds[0].changed_files, Some(2));
    let mut s = seen(&[
        start(1, T0),
        end(1, T0 + 1_000, "completed", 4),
        start(2, T0 + 2_000),
        end(2, T0 + 3_000, "completed", 2),
    ]);
    s.note_changed(Some(5));
    let g = s.listed().unwrap();
    assert!(
        g.rounds.iter().all(|r| r.changed_files.is_none()),
        "{:?}",
        g.rounds
    );
    let mut s = seen(&[start(1, T0)]);
    s.note_changed(Some(1));
    assert_eq!(s.listed().unwrap().rounds[0].changed_files, None);
}

#[test]
fn i1110_a_round_still_open_has_no_end_and_an_end_without_its_start_stands_alone() {
    let s = seen(&[end(4, T0, "aborted", 2), start(5, T0 + 2_000)]);
    let g = s.listed().unwrap();
    assert_eq!(g.rounds.len(), 2, "{:?}", g.rounds);
    assert_eq!(
        (g.rounds[0].n, g.rounds[0].started_at.as_deref()),
        (4, None)
    );
    assert_eq!(g.rounds[0].status.as_deref(), Some("aborted"));
    assert_eq!(g.rounds[1].n, 5);
    assert!(
        g.rounds[1].ended_at.is_none()
            && g.rounds[1].status.is_none()
            && g.rounds[1].iterations.is_none()
    );
}

#[test]
fn i1110_a_start_numbered_one_opens_the_rounds_of_the_next_engine_process() {
    let s = seen(&[
        start(1, T0),
        end(1, T0 + 1_000, "completed", 1),
        start(1, T0 + 5_000),
        end(1, T0 + 6_000, "failed", 3),
    ]);
    let g = s.listed().unwrap();
    let keys: Vec<(u32, u64, Option<&str>)> = g
        .rounds
        .iter()
        .map(|r| (r.process, r.n, r.status.as_deref()))
        .collect();
    assert_eq!(keys, [(1, 1, Some("completed")), (2, 1, Some("failed"))]);
}

#[test]
fn i1110_a_second_end_line_of_a_round_that_ended_changes_nothing() {
    let s = seen(&[
        start(1, T0),
        end(1, T0 + 1_000, "completed", 1),
        end(1, T0 + 9_000, "failed", 9),
    ]);
    let g = s.listed().unwrap();
    assert_eq!(g.rounds.len(), 1, "{:?}", g.rounds);
    let r = &g.rounds[0];
    assert_eq!(
        (r.ended_at.as_deref(), r.status.as_deref(), r.iterations),
        (Some("2026-12-02T23:47:37Z"), Some("completed"), Some(1))
    );
}

#[test]
fn i1110_past_the_limit_the_first_and_the_last_rounds_are_kept_and_the_rest_counted() {
    let mut lines = Vec::new();
    for n in 1..=200u64 {
        lines.push(start(n, T0 + n * 1_000));
        lines.push(end(n, T0 + n * 1_000 + 500, "completed", 1));
    }
    let g = seen(&lines).listed().unwrap();
    assert_eq!(g.rounds.len(), MAX_DIRECT_ATTEMPTS);
    assert_eq!(g.left_out as usize, 200 - MAX_DIRECT_ATTEMPTS);
    let tail = MAX_DIRECT_ATTEMPTS / 2;
    let head = MAX_DIRECT_ATTEMPTS - tail;
    assert_eq!(g.rounds[0].n, 1);
    assert_eq!(g.rounds[head - 1].n, head as u64);
    assert_eq!(g.rounds[head].n, 200 - tail as u64 + 1);
    assert_eq!(g.rounds.last().unwrap().n, 200);
}

/// The review of issue 1110: the rounds log is the engine user's file, so the collector keeps at most `MAX_DIRECT_ATTEMPTS` rounds whatever
/// the log holds (the first and the last ones and a count of the rest), and an end line looks only at the rounds kept.
#[test]
fn i1110_a_log_of_a_hundred_thousand_lines_keeps_at_most_the_listed_rounds() {
    const ROUNDS: u64 = 50_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rounds.jsonl");
    let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    for n in 1..=ROUNDS {
        writeln!(f, "{}", start(n, T0 + n * 1_000)).unwrap();
        let calls = u32::try_from(n % 7).unwrap();
        writeln!(f, "{}", end(n, T0 + n * 1_000 + 500, "completed", calls)).unwrap();
    }
    drop(f);
    let mut reader = RoundsReader::new(path);
    let mut s = RoundsSeen::default();
    let (mut lines, mut polls, mut most) = (0usize, 0usize, 0usize);
    loop {
        let p = reader.poll();
        if p.lines.is_empty() {
            break;
        }
        polls += 1;
        lines += p.lines.len();
        s.read(&p);
        most = most.max(s.kept());
        assert!(
            polls < 10_000,
            "the reader never reached the end of the log"
        );
    }
    assert_eq!(lines, 2 * ROUNDS as usize);
    assert!(polls > 2, "the log is read in pieces: {polls} reads");
    assert!(
        most <= MAX_DIRECT_ATTEMPTS,
        "the collector stored {most} rounds"
    );
    let g = s.listed().unwrap();
    let tail = MAX_DIRECT_ATTEMPTS / 2;
    let head = MAX_DIRECT_ATTEMPTS - tail;
    assert_eq!(u64::from(g.left_out), ROUNDS - MAX_DIRECT_ATTEMPTS as u64);
    let ns: Vec<u64> = g.rounds.iter().map(|r| r.n).collect();
    let want: Vec<u64> = (1..=head as u64)
        .chain(ROUNDS - tail as u64 + 1..=ROUNDS)
        .collect();
    assert_eq!(ns, want);
    for r in &g.rounds {
        assert_eq!(r.process, 1, "{r:?}");
        assert_eq!(r.status.as_deref(), Some("completed"), "{r:?}");
        assert_eq!(r.iterations, Some(u32::try_from(r.n % 7).unwrap()), "{r:?}");
    }
}

#[test]
fn i1110_an_end_closes_its_round_among_the_first_ones_kept() {
    let mut lines: Vec<String> = (1..=60u64).map(|n| start(n, T0 + n * 1_000)).collect();
    lines.push(end(10, T0 + 99_000, "completed", 2));
    let g = seen(&lines).listed().unwrap();
    assert_eq!((g.rounds.len(), g.left_out), (60, 0));
    let r = &g.rounds[9];
    assert_eq!(
        (r.n, r.status.as_deref(), r.iterations),
        (10, Some("completed"), Some(2))
    );
    assert_eq!(g.rounds.iter().filter(|r| r.status.is_some()).count(), 1);
}

#[test]
fn i1110_an_end_of_a_round_left_out_changes_nothing_listed() {
    let mut lines: Vec<String> = (1..=100u64).map(|n| start(n, T0 + n * 1_000)).collect();
    let before = seen(&lines).listed().unwrap();
    lines.push(end(50, T0 + 200_000, "completed", 3));
    let after = seen(&lines).listed().unwrap();
    assert_eq!(after.left_out, 100 - MAX_DIRECT_ATTEMPTS as u32);
    assert_eq!(after, before);
}

#[test]
fn i1110_a_long_word_is_cut_and_a_time_past_year_9999_is_left_out() {
    let long = "w".repeat(MAX_DIRECT_DETAIL_CHARS + 50);
    let s = seen(&[start(1, 253_402_300_800_000), end(1, T0, &long, 1)]);
    let r = &s.listed().unwrap().rounds[0];
    assert_eq!(r.started_at, None);
    assert_eq!(
        r.status.as_deref().unwrap().chars().count(),
        MAX_DIRECT_DETAIL_CHARS
    );
}

#[test]
fn i1110_a_log_with_no_round_lists_none() {
    assert!(seen(&[]).listed().is_none());
    assert!(RoundsSeen::default().listed().is_none());
}

// ---- the whole agent ------------------------------------------------------------------------------------------------------------------

/// The settings of direct_goal.rs's tests: the plugin folder like the image's and times short enough to run in seconds.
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

async fn run(d: &Direct, modules: Vec<Arc<dyn DirectHook>>) {
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

/// The lines of the observer's log, as the engine wrote them.
fn log_lines(d: &Direct) -> Vec<serde_json::Value> {
    std::fs::read_to_string(
        d.agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
    )
    .unwrap_or_default()
    .lines()
    .map(|l| serde_json::from_str(l).unwrap())
    .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1110_the_summary_of_a_goal_loop_run_lists_every_round_of_the_log() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_fixes_then_passes",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    run(&d, vec![goal]).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let ends: Vec<serde_json::Value> = log_lines(&d)
        .into_iter()
        .filter(|l| l["ev"] == "end")
        .collect();
    assert!(ends.len() >= 2, "{ends:?}");
    let g = s
        .goal_rounds
        .expect("the summary lists the goal loop's rounds");
    assert_eq!(g.left_out, 0);
    assert_eq!(g.rounds.len(), ends.len(), "{:?}", g.rounds);
    for (r, e) in g.rounds.iter().zip(&ends) {
        assert_eq!(Some(r.n), e["n"].as_u64(), "{r:?}");
        assert_eq!(r.status.as_deref(), e["status"].as_str(), "{r:?}");
        assert_eq!(r.process, 1);
        assert!(
            r.started_at.as_deref().is_some_and(|t| t.ends_with('Z')),
            "{r:?}"
        );
        assert!(
            r.ended_at.as_deref().is_some_and(|t| t.ends_with('Z')),
            "{r:?}"
        );
    }
    let wire = serde_json::to_value(d.summary()).unwrap();
    assert!(wire.get("goalRounds").is_some(), "{wire}");
}

// Protocol 1.75.0: the whole agent. In the scenario the first follow-up round (2) edits one file and the next (3) edits none; each round's
// start is followed by 400 ms of silence, far longer than the 20 ms between two reads, so each end line is read alone.
#[tokio::test(flavor = "multi_thread")]
async fn i1110_the_summary_says_how_many_files_each_round_changed() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_counts_changed_files",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    run(&d, vec![goal]).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let g = s
        .goal_rounds
        .expect("the summary lists the goal loop's rounds");
    let files = |n: u64| g.rounds.iter().find(|r| r.n == n).map(|r| r.changed_files);
    // The first round, the prompt's, is counted against the tree as the session began: it wrote the files of its transcript.
    assert!(files(1).flatten().is_some_and(|n| n >= 1), "{:?}", g.rounds);
    assert_eq!(files(2), Some(Some(1)), "{:?}", g.rounds);
    assert_eq!(files(3), Some(Some(0)), "{:?}", g.rounds);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1110_a_run_without_the_goal_loop_lists_no_round() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    run(&d, vec![]).await;
    let s = d.summary();
    assert_eq!(s.goal_rounds, None);
    assert!(serde_json::to_value(s).unwrap().get("goalRounds").is_none());
}

/// Issue 1035: the goal module answers the read of the highest run (`DirectHook::highest_run`) from the observer's rounds log
/// with a reader of its own, as it answers the question about an open round. After a whole run whose engine made follow-up
/// rounds of its own in one process, the answer is the highest number the observer wrote. Before, the module had no answer.
#[tokio::test(flavor = "multi_thread")]
async fn i1035_the_goal_module_reads_the_highest_run_of_the_rounds_log() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_fixes_then_passes",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    run(&d, vec![goal.clone()]).await;
    let lines = log_lines(&d);
    let highest = lines.iter().filter_map(|l| l["n"].as_u64()).max();
    // TRIGGER PRESENT: the engine made rounds of its own after the run of the prompt, in one engine process.
    assert!(
        highest.is_some_and(|n| n >= 2),
        "the engine made no round of its own: the test proves nothing: {lines:?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| l["ev"] == "start" && l["n"] == 1)
            .count(),
        1,
        "more than one engine process wrote the log: the test proves nothing: {lines:?}"
    );
    let before = std::fs::read(
        d.agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
    )
    .unwrap();
    assert_eq!(goal.highest_run(), highest, "{lines:?}");
    assert_eq!(
        std::fs::read(
            d.agent_data()
                .join("data/plugins/harness-rounds/rounds.jsonl")
        )
        .unwrap(),
        before,
        "the read writes nothing"
    );
}
