//! Issue 1390: while the run's goal is open, a stop of the goal loop's brake for no progress is no finished work. Every stop of the four
//! no-progress rules (`GOAL_NO_PROGRESS_RULES`: `round-no-progress`, `no-progress`, `text-only-stall`, `dead-loop`) comes with the goal still
//! open, by construction of agentd's goal machine, so run-session ends such a run `stalled` with the reason `no_progress` and the resume mode
//! `follow_up` whatever `workFiles` is: 0, a count of changed files, or absent. The typed `goalStop` of `summary.json` decides, never the
//! words of the detail or of the goal card, and `plan_delivery::goal_stop_of` still keeps it only for the final bundle at the counted head
//! and a turn that did not end `failed`. The reason adds one clause when the summary lists the goal loop's rounds: the end words of the
//! newest rounds and Cline's last non-blank line, quoted, with secret shapes hidden, on one line, cut at a word, left out when it holds a
//! word the product never uses for a run, and within `MAX_DIRECT_DETAIL_CHARS`. The zip and the pull request are still delivered.
//! `blocked-twice`, `unfinished-claim` and `goal-cleared` keep their status.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, MAX_DIRECT_DETAIL_CHARS, s3};
use harness_protocol::goal::{GoalStatus, ResumeMode};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// The detail the in-round brake writes (`agentd` `goal/watch.rs`), as in the tests of issue 1174.
const BRAKE_DETAIL: &str = "The harness ended the run: Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress. Rule: round-no-progress.";
const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";
const RULES: [&str; 4] = [
    "round-no-progress",
    "no-progress",
    "text-only-stall",
    "dead-loop",
];
const CODE: &str = "no_progress: ";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The summary of a session the goal loop stopped: `stopped_other` with the harness's words, Cline's last message `message`, the typed
/// stop `goal_stop` and, when given, the rounds of the goal loop.
fn stopped_summary(goal_stop: Value, message: &str, rounds: Option<Value>) -> Vec<u8> {
    let s = summary(DirectOutcome::StoppedOther, Some(message), true);
    let mut v = serde_json::to_value(&s).unwrap();
    v["detail"] = json!(BRAKE_DETAIL);
    v["label"] = json!(DirectOutcome::StoppedOther.label_for(Some(BRAKE_DETAIL)));
    v["goalStop"] = goal_stop;
    if let Some(r) = rounds {
        v["goalRounds"] = r;
    }
    serde_json::to_vec(&v).unwrap()
}

/// A run that ended with this summary, planned and finalized as the machine does: the plan, then `finalize` with a pull request.
async fn delivered_with(summary: Vec<u8>) -> (Mem, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    mem.put_blob(&s3::summary_key(RUN), summary);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    (mem, p)
}

async fn delivered(goal_stop: Value) -> (Mem, Value) {
    delivered_with(stopped_summary(goal_stop, "I read the parser.", None)).await
}

fn event(mem: &Mem, kind: &str) -> Value {
    mem.events()
        .into_iter()
        .find(|(t, _)| t == kind)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("{kind}"))
}

/// Two rounds that ended `completed` with no changed file, as agentd's summary lists them.
fn two_quiet_rounds() -> Value {
    json!({"rounds": [
        {"process": 1, "n": 1, "status": "completed", "iterations": 4, "changedFiles": 0},
        {"process": 1, "n": 2, "status": "completed", "iterations": 1, "changedFiles": 0},
    ]})
}

fn reason_of(mem: &Mem) -> String {
    let reason = mem.run().status_reason.unwrap();
    assert!(reason.starts_with(CODE), "{reason}");
    assert!(
        reason.chars().count() <= MAX_DIRECT_DETAIL_CHARS + CODE.len(),
        "{reason}"
    );
    assert!(!reason.contains('\n'), "one line: {reason}");
    reason
}

#[tokio::test]
async fn i1390_every_no_progress_rule_with_changed_or_uncounted_files_ends_stalled() {
    for rule in RULES {
        for stop in [json!({"rule": rule, "workFiles": 2}), json!({"rule": rule})] {
            let (mem, p) = delivered(stop.clone()).await;
            let run = mem.run();
            assert_eq!(
                run.status,
                GoalStatus::Stalled,
                "TRIGGER PRESENT: a stop of {rule} with the goal open ends {:?} ({stop})",
                run.status
            );
            assert_eq!(run.resume_mode, Some(ResumeMode::FollowUp), "{stop}");
            let reason = reason_of(&mem);
            assert!(
                reason.contains(&format!("(rule {rule})")),
                "{stop}: {reason}"
            );
            let card = event(&mem, "run.completed");
            assert_eq!(card["status"], json!("stalled"), "{stop}: {card}");
            // The work is still delivered: the plan opens the pull request and packages the zip, and the zip is announced.
            assert_eq!(p["deliver"], json!(true), "{p}");
            assert_eq!(p["pushPr"]["operation"], json!("push-pr"), "{p}");
            assert!(p["package"].is_object(), "{p}");
            let ready = event(&mem, "delivery.ready");
            assert_eq!(ready["prUrl"], json!(PR), "{ready}");
            assert_eq!(
                ready["artifactId"],
                json!("zip-0123456789abcdef0123"),
                "{ready}"
            );
        }
    }
}

#[tokio::test]
async fn i1390_the_reason_says_how_many_files_changed_or_that_they_could_not_be_counted() {
    let (mem, _) = delivered(json!({"rule": "dead-loop", "workFiles": 2})).await;
    assert_eq!(
        reason_of(&mem),
        "no_progress: the harness ended the run because Cline made no progress (rule dead-loop), and 2 files changed outside the run's records and are delivered"
    );
    let (mem, _) = delivered(json!({"rule": "no-progress", "workFiles": 1})).await;
    assert_eq!(
        reason_of(&mem),
        "no_progress: the harness ended the run because Cline made no progress (rule no-progress), and 1 file changed outside the run's records and is delivered"
    );
    let (mem, _) = delivered(json!({"rule": "text-only-stall"})).await;
    assert_eq!(
        reason_of(&mem),
        "no_progress: the harness ended the run because Cline made no progress (rule text-only-stall), and the files changed outside the run's records could not be counted"
    );
}

#[tokio::test]
async fn i1390_the_pinned_sentence_of_a_stop_with_no_work_file_and_no_rounds_is_unchanged() {
    let (mem, _) = delivered(json!({"rule": "round-no-progress", "workFiles": 0})).await;
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    assert_eq!(
        reason_of(&mem),
        "no_progress: the harness ended the run because Cline made no progress (rule round-no-progress), and no file changed outside the run's records"
    );
}

#[tokio::test]
async fn i1390_with_rounds_the_reason_names_their_ends_and_quotes_cline_s_last_line() {
    let message = "I read the parser.\nThe tokenizer still fails on nested brackets.\nI will wait for the reviewer.\n\n  \n";
    let stop = json!({"rule": "dead-loop", "workFiles": 0});
    let (mem, p) = delivered_with(stopped_summary(stop, message, Some(two_quiet_rounds()))).await;
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    assert_eq!(
        reason_of(&mem),
        "no_progress: the harness ended the run because Cline made no progress (rule dead-loop), and no file changed outside the run's records; the last 2 rounds of the goal loop ended completed and completed, none of them with a changed file, and Cline's last line was \"I will wait for the reviewer\"",
        "plan: {p}"
    );
}

#[tokio::test]
async fn i1390_the_clause_names_at_most_the_three_newest_rounds() {
    let rounds = json!({"rounds": [
        {"process": 1, "n": 1, "status": "completed", "iterations": 4, "changedFiles": 3},
        {"process": 1, "n": 2, "status": "failed", "iterations": 2, "changedFiles": 1},
        {"process": 1, "n": 3, "status": "aborted", "iterations": 2, "changedFiles": 0},
        {"process": 1, "n": 4, "status": "completed", "iterations": 1, "changedFiles": 0},
    ]});
    let stop = json!({"rule": "no-progress", "workFiles": 4});
    let (mem, _) = delivered_with(stopped_summary(stop, "Done for now.", Some(rounds))).await;
    let reason = reason_of(&mem);
    assert!(
        reason.ends_with("; the last 3 rounds of the goal loop ended failed, aborted and completed, and Cline's last line was \"Done for now\""),
        "{reason}"
    );
    assert!(
        reason.contains("and 4 files changed outside the run's records and are delivered;"),
        "{reason}"
    );
}

#[tokio::test]
async fn i1390_a_last_line_with_a_banned_claim_word_is_not_quoted() {
    let stop = json!({"rule": "dead-loop", "workFiles": 0});
    let message = "I read the parser.\nThe parser is tested and works.";
    let (mem, _) = delivered_with(stopped_summary(stop, message, Some(two_quiet_rounds()))).await;
    let reason = reason_of(&mem);
    assert!(
        reason.ends_with("; the last 2 rounds of the goal loop ended completed and completed, none of them with a changed file"),
        "{reason}"
    );
    assert!(!reason.to_lowercase().contains("tested"), "{reason}");
    assert!(!reason.contains("last line"), "{reason}");
}

#[tokio::test]
async fn i1390_the_quote_hides_secret_shapes_and_is_cut_at_a_word_within_the_limit() {
    // A key-like stand-in built at run time, never a value in the file.
    let key = format!("{}{}", "AKIA", "Q".repeat(16));
    let line = format!("I used {key} and \"then\" waited. {}", "word ".repeat(400));
    let stop = json!({"rule": "round-no-progress", "workFiles": 0});
    let (mem, _) = delivered_with(stopped_summary(stop, &line, Some(two_quiet_rounds()))).await;
    let reason = reason_of(&mem);
    assert!(!reason.contains(&key), "{reason}");
    assert!(reason.contains("<redacted>"), "{reason}");
    assert!(reason.contains("'then' waited; word"), "{reason}");
    assert!(
        reason.ends_with("word…\""),
        "cut at a word with an ellipsis: {reason}"
    );
}

#[tokio::test]
async fn i1390_the_other_rules_keep_their_status_and_take_no_clause() {
    for rule in ["blocked-twice", "goal-cleared"] {
        let stop = json!({"rule": rule, "workFiles": 2});
        let (mem, p) = delivered_with(stopped_summary(
            stop.clone(),
            "BLOCKED: the registry cannot be reached",
            Some(two_quiet_rounds()),
        ))
        .await;
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Complete, "{stop}");
        assert!(
            run.status_reason.is_none(),
            "{stop}: {:?}",
            run.status_reason
        );
        assert!(p.get("roundsClause").is_none(), "{p}");
    }
}

#[tokio::test]
async fn i1390_a_no_progress_stop_that_changed_project_files_is_stalled_with_its_stop_on_the_item_and_the_card()
 {
    // The case `i1235_outcome_code.rs` held before issue 1390: the goal loop stopped the run after rounds without a change, and the run
    // had changed 60 files of the project. It ends stalled now; the stop is still on the search item and on run.completed.
    let stop = json!({"rule": "no-progress", "workFiles": 60});
    let (mem, _) = delivered(stop.clone()).await;
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("stopped_other"),
        "{item:?}"
    );
    let stored: Option<Value> = item
        .get("goalStop")
        .map(|t| serde_json::from_str(t).unwrap());
    assert_eq!(stored, Some(stop.clone()), "{item:?}");
    let done = event(&mem, "run.completed");
    assert_eq!(done["goalStop"], stop, "run.completed: {done}");
    assert_eq!(done["status"], "stalled", "{done}");
    assert!(
        reason_of(&mem).contains("60 files changed outside the run's records and are delivered"),
        "{:?}",
        mem.run().status_reason
    );
}

#[tokio::test]
async fn i1390_the_longest_clause_keeps_the_reason_within_the_limit_with_its_quote_closed() {
    // Three round words of the longest form the clause names, a stop with no count and a last line far past the quote's room.
    let word = "a".repeat(32);
    let rounds = json!({"rounds": [
        {"process": 1, "n": 1, "status": word, "iterations": 1, "changedFiles": 0},
        {"process": 1, "n": 2, "status": word, "iterations": 1, "changedFiles": 0},
        {"process": 1, "n": 3, "status": word, "iterations": 1, "changedFiles": 0},
    ]});
    let line = "word ".repeat(400);
    let stop = json!({"rule": "round-no-progress"});
    let (mem, _) = delivered_with(stopped_summary(stop, &line, Some(rounds))).await;
    let reason = reason_of(&mem);
    assert!(
        reason.contains(&format!("ended {word}, {word} and {word}")),
        "{reason}"
    );
    assert!(
        reason.ends_with("word…\""),
        "the quote is cut at a word and closed: {reason}"
    );
    // A word of another form reads `unknown`.
    let rounds = json!({"rounds": [
        {"process": 1, "n": 1, "status": "a".repeat(33), "iterations": 1},
        {"process": 1, "n": 2, "status": "Tested", "iterations": 1},
    ]});
    let stop = json!({"rule": "no-progress", "workFiles": 2});
    let (mem, _) = delivered_with(stopped_summary(stop, "Next.", Some(rounds))).await;
    let reason = reason_of(&mem);
    assert!(
        reason.ends_with("; the last 2 rounds of the goal loop ended unknown and unknown, and Cline's last line was \"Next\""),
        "{reason}"
    );
}
