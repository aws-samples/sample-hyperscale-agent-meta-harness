//! The review round of the direct driver end to end, in process: `POST /invocations` with `kind: "direct"`
//! against a fake AWS (S3 and the internal API) and the fake ACP engine, with a real git repository (the run's bundle). The shared test world
//! switches the stage's round off so that every other test sends the one prompt it always sent; these tests switch it on through the stage's
//! setting, or leave it to the request's `review` member. The pure rules and the stage loop are pinned in `direct_review.rs`; this file pins the
//! wiring: the request member, the stage setting, the real git reads, the summary and the events.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use direct_support::{CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::direct::{
    DirectOutcome, REVIEW_COMPLETED, REVIEW_FAILED, REVIEW_RAN, REVIEW_SKIP_OFF, REVIEW_SKIPPED,
    ReviewOptions,
};
use harness_protocol::envelope::EventType;
use serde_json::json;
use std::time::Duration;

/// The stage's switch on, and its guard at the least the setting allows: the test world's run has two minutes, which is less than the stage's
/// default guard of 20 minutes (the round would be skipped as "no_time").
fn stage_on() -> Option<CfgEdit> {
    Some(Box::new(|cfg: &mut Config| {
        cfg.direct.review_round = true;
        cfg.direct.review_guard = Duration::from_secs(60);
    }))
}

/// `nudge_done`: the engine edits two files and ends its turn with "I made a start."; its second answer is "DONE: everything is finished.".
fn opts() -> Opts {
    Opts {
        scenario: "nudge_done",
        edit_cfg: stage_on(),
        // Minutes, not seconds, so that a loaded host does not use up the guard before the first turn ends.
        timeout_s: 900,
        ..Opts::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_done_run_with_changed_files_is_followed_by_one_review_prompt_and_the_summary_records_it()
{
    let d = Direct::start(opts()).await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "{sent:?} {:?}", d.summary().review);
    assert_eq!(sent[0], PROMPT);
    let s = d.summary();
    let base = s
        .git
        .base_sha
        .clone()
        .expect("the run started from a commit");
    let review = &sent[1];
    assert!(
        review.starts_with("Review this delivery as the maintainer who must merge it"),
        "{review}"
    );
    assert!(
        review.contains(&format!("the commit you started from: {base}.")),
        "{review}"
    );
    assert!(!review.contains("{{"), "every token is replaced: {review}");
    assert!(
        review.contains("- Changed files: 2 (src/calc.py, tests/test_calc.py)."),
        "{review}"
    );
    assert!(
        review.contains("- New top-level folders: none."),
        "{review}"
    );
    assert!(
        review.contains("- Files under .ham/ (records the harness reads; keep them): none."),
        "{review}"
    );
    assert!(review.contains("- Untracked files: 0."), "{review}");

    // The label is the one it always was, and the message is the round's.
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert_eq!(s.label, "Cline reported done");
    assert_eq!(
        s.cline_message.as_deref(),
        Some("DONE: everything is finished.")
    );
    assert_eq!(s.git.files_changed, 2);
    s.validate().unwrap();
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_COMPLETED));
    assert_eq!(r.reason, None);
    // The fake engine commits nothing, so HEAD is the base before and after, and the round changed no file.
    assert_eq!(r.commit_before.as_deref(), Some(base.as_str()));
    assert_eq!(r.commit_after.as_deref(), Some(base.as_str()));
    assert_eq!(r.changed_files, Some(false));
    assert!(r.seconds.is_some());
    // One turn.started and one turn.ended however many prompts the turn held; the card sees the round's two events.
    assert_eq!(d.events_of(EventType::TurnStarted).len(), 1);
    assert_eq!(d.events_of(EventType::TurnEnded).len(), 1);
    let kinds: Vec<(String, String)> = d
        .events_of(EventType::TurnProgress)
        .iter()
        .filter(|v| v["kind"] == "review-round")
        .map(|v| {
            (
                v["phase"].as_str().unwrap().to_string(),
                v["text"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    assert_eq!(kinds[0].0, "start");
    assert_eq!(kinds[1].0, "end");
    assert!(kinds[1].1.contains("asked Cline once"), "{kinds:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_can_switch_the_round_off_for_one_run() {
    let d = Direct::start(Opts {
        review: Some(json!({"mode": "off"})),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received(), vec![PROMPT.to_string()]);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    let r = s.review.expect("the skip is recorded");
    assert_eq!(r.status, REVIEW_SKIPPED);
    assert_eq!(r.reason.as_deref(), Some(REVIEW_SKIP_OFF));
    assert!(
        d.events_of(EventType::TurnProgress)
            .iter()
            .all(|v| v["kind"] != "review-round")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stage_switch_beats_a_request_that_asks_for_the_round() {
    let d = Direct::start(Opts {
        scenario: "nudge_done",
        review: Some(
            serde_json::to_value(ReviewOptions::with_text("Look again {{facts}}", None)).unwrap(),
        ),
        // The shared world has the round off: no `edit_cfg`.
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1);
    let r = d.summary().review.expect("the skip is recorded");
    assert_eq!(r.reason.as_deref(), Some(REVIEW_SKIP_OFF));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_text_of_the_request_is_the_prompt_with_the_tokens_filled_in() {
    let d = Direct::start(Opts {
        review: Some(
            serde_json::to_value(ReviewOptions::with_text(
                "Check {{base}} again.\n{{facts}}\nThat is all.\n",
                Some(300),
            ))
            .unwrap(),
        ),
        ..opts()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "{sent:?} {:?}", d.summary().review);
    let base = d.summary().git.base_sha.unwrap();
    assert!(
        sent[1].starts_with(&format!("Check {base} again.\n- Changed files: 2")),
        "{}",
        sent[1]
    );
    assert!(sent[1].ends_with("\nThat is all.\n"), "{}", sent[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_the_check_refuses_ends_the_run_before_any_model_call() {
    let mut bad = serde_json::to_value(ReviewOptions::with_text("Look again", None)).unwrap();
    bad["guardS"] = json!(5);
    let d = Direct::start(Opts {
        review: Some(bad),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert!(d.prompts_received().is_empty(), "no model call");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed);
    let detail = s.detail.unwrap_or_default();
    assert!(
        detail.contains("review: guardS") && !detail.contains("Look again"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_changed_no_file_records_why_the_round_did_not_run() {
    let d = Direct::start(Opts {
        scenario: "nudge_idle",
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1, "{:?}", d.prompts_received());
    let s = d.summary();
    let r = s.review.expect("the skip is recorded");
    assert_eq!(r.status, REVIEW_SKIPPED);
    assert!(
        matches!(
            r.reason.as_deref(),
            Some("no_changed_file") | Some("not_done")
        ),
        "{r:?}"
    );
}

/// Issue 1083: the work turn ends with "I made a start." and the round's turn with "DONE: everything is finished.". The summary keeps both,
/// the first as the message before the round.
#[tokio::test(flavor = "multi_thread")]
async fn i1083_the_summary_keeps_the_message_of_the_turn_before_the_round_beside_its_answer() {
    let d = Direct::start(opts()).await;
    d.invoke().await;
    let s = d.summary();
    s.validate().unwrap();
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["clineMessage"], "DONE: everything is finished.");
    assert_eq!(v["messageBeforeReview"], "I made a start.");
}

/// Issue 1083: a run whose round did not run writes no such member; its summary is the one it always was.
#[tokio::test(flavor = "multi_thread")]
async fn i1083_a_run_without_the_round_writes_no_message_before_it() {
    let d = Direct::start(Opts {
        review: Some(json!({"mode": "off"})),
        ..opts()
    })
    .await;
    d.invoke().await;
    let v = serde_json::to_value(d.summary()).unwrap();
    assert!(v.get("messageBeforeReview").is_none(), "{v}");
}

// Issue 1102 of the tracker: the review round changed files after the work turn.
/// The work turn of `review_round_edits` leaves `src/calc.py` and `tests/test_calc.py` changed and uncommitted; the review answer writes
/// `docs/review.md` and `.ham/review-notes.md` and ends with a message. The summary's record names the paths outside `.ham/` that differ between
/// the head when the round began and the delivered head, and the label is the one it always was.
#[tokio::test(flavor = "multi_thread")]
async fn i1102_the_summary_names_the_paths_outside_ham_that_differ_from_the_head_the_round_began_at()
 {
    let d = Direct::start(Opts {
        scenario: "review_round_edits",
        ..opts()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert_eq!(s.label, "Cline reported done");
    s.validate().unwrap();
    let base = s
        .git
        .base_sha
        .clone()
        .expect("the run started from a commit");
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_COMPLETED));
    assert_eq!(r.commit_before.as_deref(), Some(base.as_str()));
    assert_eq!(r.changed_files, Some(true));
    assert_eq!(r.delivered_changed_path_count, Some(3), "{r:?}");
    assert_eq!(
        r.delivered_changed_paths.as_deref(),
        Some(
            &[
                "docs/review.md".to_string(),
                "src/calc.py".to_string(),
                "tests/test_calc.py".to_string()
            ][..]
        ),
        "{r:?}"
    );
    // The note under .ham/ is in the delivered head, and the record leaves it out.
    assert_eq!(s.git.files_changed, 4);
    let sentence = r.sentence();
    assert!(
        sentence
            .contains("in 3 paths outside .ham/: docs/review.md, src/calc.py, tests/test_calc.py."),
        "{sentence}"
    );
}

/// A round that changed no file leaves the record without the paths of the delivered head: what differs then is the work turn's own.
#[tokio::test(flavor = "multi_thread")]
async fn i1102_a_round_that_changed_no_file_records_no_delivered_paths() {
    let d = Direct::start(opts()).await;
    d.invoke().await;
    let r = d.summary().review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.changed_files, Some(false));
    assert_eq!(r.delivered_changed_path_count, None);
    assert_eq!(r.delivered_changed_paths, None);
}

// Issue 1293: the review round changed the product after the work turn's checks.
/// `review_round_edits`: the review answer writes `docs/review.md` beside a note under `.ham/`, after a work turn that left two files outside
/// `.ham/` uncommitted. Three paths outside `.ham/` differ between the head the round began at and the delivered head, so the round's sentence
/// in the summary's record says in one line, after the sentence that counts the paths, that goal checks before the round ran on an earlier head.
#[tokio::test(flavor = "multi_thread")]
async fn i1293_a_review_change_outside_ham_puts_the_goal_line_in_the_summary() {
    let d = Direct::start(Opts {
        scenario: "review_round_edits",
        ..opts()
    })
    .await;
    d.invoke().await;
    let s = d.summary();
    s.validate().unwrap();
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.delivered_changed_path_count, Some(3), "{r:?}");
    let sentence = r.sentence();
    assert_eq!(
        sentence
            .matches("Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table for the final commit, if the round gave one, is in the round's last message.")
            .count(),
        1,
        "{sentence}"
    );
}

/// `review_round_records_only`: the work turn writes a note under `.ham/` and the review answer another one; no path outside `.ham/` differs
/// from the head the round began at, so the summary's record has no goal line.
#[tokio::test(flavor = "multi_thread")]
async fn i1293_a_review_change_inside_ham_only_puts_no_goal_line_in_the_summary() {
    let d = Direct::start(Opts {
        scenario: "review_round_records_only",
        ..opts()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "the round ran: {sent:?}");
    let s = d.summary();
    s.validate().unwrap();
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_COMPLETED));
    assert_eq!(r.changed_files, Some(true), "{r:?}");
    assert_eq!(r.delivered_changed_path_count, Some(0), "{r:?}");
    let sentence = r.sentence();
    assert!(
        sentence.contains("No path outside .ham/ differs between"),
        "{sentence}"
    );
    assert!(!sentence.contains("Goal checks"), "{sentence}");
}

// The review of issue 1293's change: the goal line states only what the harness read from git.
/// `review_round_records_after_work`: the work turn of `nudge_done` leaves `src/calc.py` and `tests/test_calc.py` changed and uncommitted,
/// and the review answer writes only a note under `.ham/`. Two paths outside `.ham/` differ between the head the round began at and the
/// delivered head, and both are the work turn's own: the review changed nothing outside `.ham/`, so the default prompt never asked it for a
/// VERIFY table, and the work turn's checks may have run on those files. The line says that the goal checks before the round ran on an earlier head
/// and that the heads differ; it names the round's last message only as where a VERIFY table would be, if the round gave one.
#[tokio::test(flavor = "multi_thread")]
async fn d1293fix_a_review_that_writes_only_ham_after_uncommitted_work_claims_no_goal_checks() {
    let d = Direct::start(Opts {
        scenario: "review_round_records_after_work",
        ..opts()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "the round ran: {sent:?}");
    let s = d.summary();
    s.validate().unwrap();
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_COMPLETED));
    assert_eq!(r.changed_files, Some(true), "{r:?}");
    assert_eq!(r.delivered_changed_path_count, Some(2), "{r:?}");
    assert_eq!(
        r.delivered_changed_paths.as_deref(),
        Some(&["src/calc.py".to_string(), "tests/test_calc.py".to_string()][..]),
        "{r:?}"
    );
    let sentence = r.sentence();
    assert_eq!(
        sentence
            .matches("Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table for the final commit, if the round gave one, is in the round's last message.")
            .count(),
        1,
        "{sentence}"
    );
    for claim in [
        "read the goal checks of the final commit in the round's last message",
        "do not cover the delivered head",
    ] {
        assert!(
            !sentence.contains(claim),
            "the sentence claims \"{claim}\": {sentence}"
        );
    }
}

// Issue 1321: the run card carries the review round's goal-check line. The end-of-round event is built before the end sequence measures
// the delivered head, so agentd records one more `review-round` event, phase `delivered`, where it fills the delivered count, with the text
// of `DirectReview::goal_checks_sentence` of the filled record; none when that sentence does not exist.

fn review_round_events(d: &Direct) -> Vec<serde_json::Value> {
    d.events_of(EventType::TurnProgress)
        .into_iter()
        .filter(|v| v["kind"] == "review-round")
        .collect()
}

/// `review_round_edits`: three paths outside `.ham/` differ from the head the round began at. After the round's two events, a third one,
/// phase `delivered`, carries the goal-check line of the summary's record, with the members the end event has and no other.
#[tokio::test(flavor = "multi_thread")]
async fn i1321_a_review_change_outside_ham_puts_the_goal_line_on_the_card() {
    let d = Direct::start(Opts {
        scenario: "review_round_edits",
        ..opts()
    })
    .await;
    d.invoke().await;
    let s = d.summary();
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.delivered_changed_path_count, Some(3), "{r:?}");
    let goal = r
        .goal_checks_sentence()
        .expect("the record has the goal line");
    let events = review_round_events(&d);
    let phases: Vec<&str> = events
        .iter()
        .map(|v| v["phase"].as_str().unwrap())
        .collect();
    assert_eq!(phases, ["start", "end", "delivered"], "{events:?}");
    let delivered = &events[2];
    assert_eq!(
        delivered,
        &json!({"turn": 1, "kind": "review-round", "phase": "delivered", "text": goal}),
    );
    assert!(
        goal.starts_with("Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/"),
        "{goal}"
    );
}

/// The end-of-round event stays as it was: its text is the round's sentence of the record before the end sequence measured the delivered
/// head, so it holds neither the delivered sentence nor the goal line.
#[tokio::test(flavor = "multi_thread")]
async fn i1321_the_end_of_round_event_stays_as_it_was() {
    let d = Direct::start(Opts {
        scenario: "review_round_edits",
        ..opts()
    })
    .await;
    d.invoke().await;
    let s = d.summary();
    let mut before = s.review.clone().expect("the summary records the round");
    before.delivered_changed_path_count = None;
    before.delivered_changed_paths = None;
    let events = review_round_events(&d);
    let end = events
        .iter()
        .find(|v| v["phase"] == "end")
        .expect("the round's end event");
    assert_eq!(
        end,
        &json!({"turn": 1, "kind": "review-round", "phase": "end", "result": "completed", "text": before.sentence()}),
    );
    assert!(!before.sentence().contains("Goal checks"));
}

/// `review_round_records_only`: no path outside `.ham/` differs (a count of zero), so the card gets no delivered-phase event. A round that
/// changed no file (`nudge_done`) gets none either.
#[tokio::test(flavor = "multi_thread")]
async fn i1321_no_delivered_event_at_a_count_of_zero_or_without_changes() {
    for scenario in ["review_round_records_only", "nudge_done"] {
        let d = Direct::start(Opts { scenario, ..opts() }).await;
        d.invoke().await;
        let r = d.summary().review.expect("the summary records the round");
        assert_eq!(r.status, REVIEW_RAN, "{scenario}");
        assert!(r.goal_checks_sentence().is_none(), "{scenario}: {r:?}");
        let phases: Vec<String> = review_round_events(&d)
            .iter()
            .map(|v| v["phase"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(phases, ["start", "end"], "{scenario}");
    }
}

/// The text of `path` at the head of the run's one branch in its uploaded bundle; `None` when the bundle or the file is not there.
fn delivered_file(d: &Direct, path: &str) -> Option<String> {
    let bundle = d.bundle_file()?;
    let look = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(look.path())
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q", "--bare"]).status.success());
    let fetched = git(&[
        "fetch",
        "-q",
        "--no-tags",
        bundle.to_str().unwrap(),
        "+refs/heads/*:refs/heads/*",
    ]);
    assert!(fetched.status.success(), "{fetched:?}");
    let shown = git(&[
        "show",
        &format!("refs/heads/harness/{}/direct:{path}", direct_support::RUN),
    ]);
    shown
        .status
        .success()
        .then(|| String::from_utf8_lossy(&shown.stdout).into_owned())
}

// Issue 1378: a review round that changed files and ended without a message.
/// `review_round_edits_no_message`: the work turn of `review_round_edits` (two edits left uncommitted, "I made a start."), and a review answer
/// that writes `docs/review.md` and ends `end_turn` with no message text. The run ends with the round's own end, `stopped_no_message`, never
/// "reported done"; the work turn's report is kept as the message before the round, the last message is blank, and the round's record says
/// failed with changed files, in a sentence that names the round's own end.
#[tokio::test(flavor = "multi_thread")]
async fn i1378_a_review_round_that_edits_and_ends_with_no_message_ends_stopped_no_message() {
    let d = Direct::start(Opts {
        scenario: "review_round_edits_no_message",
        ..opts()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(sent.len(), 2, "the round ran once: {sent:?}");
    let s = d.summary();
    s.validate().unwrap();
    assert_eq!(s.outcome, DirectOutcome::StoppedNoMessage, "{:?}", s.review);
    assert_eq!(
        s.label,
        "Cline stopped: it ended its turn without a message"
    );
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["messageBeforeReview"], "I made a start.", "{v}");
    assert!(
        v.get("clineMessage")
            .is_none_or(|m| m.is_null() || m.as_str().is_some_and(|m| m.trim().is_empty())),
        "{v}"
    );
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_FAILED), "{r:?}");
    assert_eq!(r.changed_files, Some(true), "{r:?}");
    // Root invariant 9: the file the round wrote reaches the delivered head and is counted there, as for `review_round_edits`.
    assert_eq!(r.delivered_changed_path_count, Some(3), "{r:?}");
    assert_eq!(
        r.delivered_changed_paths.as_deref(),
        Some(
            &[
                "docs/review.md".to_string(),
                "src/calc.py".to_string(),
                "tests/test_calc.py".to_string()
            ][..]
        ),
        "{r:?}"
    );
    assert_eq!(
        delivered_file(&d, "docs/review.md").as_deref(),
        Some("# Review\n\npercent_change refuses a base of 0.\n"),
        "the round's file is in the delivered head"
    );
    let sentence = r.sentence();
    assert!(
        sentence.contains("so the outcome of the run is the round's own end"),
        "{sentence}"
    );
    assert!(
        !sentence.contains("the one the turn before it had"),
        "{sentence}"
    );
    let end = review_round_events(&d)
        .into_iter()
        .find(|v| v["phase"] == "end")
        .expect("the round's end event");
    assert_eq!(end["result"], REVIEW_FAILED);
    assert!(
        end["text"]
            .as_str()
            .unwrap()
            .contains("so the outcome of the run is the round's own end"),
        "{end}"
    );
}

/// Issue 1321: the delivered-phase event is recorded only once the bundle of the delivered head is stored. A run whose bundle never
/// goes up is delivered from a snapshot, and run-session's header and EVIDENCE.md then carry no goal-check line, so the card gets none
/// either; the same run with its bundle stored gets it (the guard).
#[tokio::test(flavor = "multi_thread")]
async fn i1321_no_delivered_event_when_the_bundle_of_the_delivered_head_is_not_stored() {
    let d = Direct::start(Opts {
        scenario: "review_round_edits",
        ..opts()
    })
    .await;
    d.aws.fail_puts(
        &harness_protocol::direct::s3::bundle_key(direct_support::RUN),
        u32::MAX,
    );
    d.invoke().await;
    let s = d.summary();
    assert_eq!(s.git.bundle_uri, None, "the bundle was not stored");
    let phases: Vec<String> = review_round_events(&d)
        .iter()
        .map(|v| v["phase"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        phases,
        ["start", "end"],
        "no goal-check line for a head delivered from a snapshot"
    );
}
