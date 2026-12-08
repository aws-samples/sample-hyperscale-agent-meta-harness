//! Issue 906: two more places where the detail of a run did not read as sentences.
//!
//! 1. A detail that ends with a question mark or an exclamation mark got "?." or "!." before the sentence about the saved copy
//!    (`plan-delivery` of a run delivered from its last snapshot, and of a run whose cancel kept the session from a successor).
//! 2. When a detail of 1,000 characters gives way to the longest notice of what the zip holds (`finalize`), the text before the notice
//!    was cut at a character and could end inside a word. It is cut at a word.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectOutcome, HARNESS_STOP_PREFIX, MAX_DIRECT_DETAIL_CHARS, zip_holds,
};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const SNAPSHOT_SHA: &str = "3333333333333333333333333333333333333333";
const SNAPSHOT_SENTENCE: &str =
    "The work is the last saved snapshot, taken at 2026-10-13 18:50 UTC.";
const WORKFLOW: &str = ".github/workflows/ci.yml";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn plan(mem: &Mem, session: Value) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session}),
    )
    .await
    .unwrap()
}

/// A run whose session was started, as `start-session` records it.
async fn started() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.clear_events();
    mem
}

// ---- the sentence about the saved copy --------------------------------------------------------------------------------------------

/// The detail `plan-delivery` writes for a session that left a summary with `detail` and no final bundle: the last snapshot is delivered.
async fn snapshot_detail(detail: &str) -> String {
    let mem = started().await;
    mem.put_snapshot(SNAPSHOT_SHA);
    let mut s = summary(DirectOutcome::StoppedTimeout, Some("m"), false);
    s.detail = Some(detail.into());
    mem.put_summary(&s);
    let p = plan(&mem, json!({"turn": {}, "failure": {}})).await;
    assert_eq!(p["headSource"], "snapshot", "{p}");
    p["detail"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn i906_a_question_or_an_exclamation_is_followed_by_the_sentence_about_the_copy() {
    assert_eq!(
        snapshot_detail("Which database?").await,
        format!("Which database? {SNAPSHOT_SENTENCE}")
    );
    assert_eq!(
        snapshot_detail("It gave up!").await,
        format!("It gave up! {SNAPSHOT_SENTENCE}")
    );
    // A detail with a period or none keeps the words it had.
    assert_eq!(
        snapshot_detail("the run reached its time limit.").await,
        format!("the run reached its time limit. {SNAPSHOT_SENTENCE}")
    );
    assert_eq!(
        snapshot_detail("the run reached its time limit").await,
        format!("the run reached its time limit. {SNAPSHOT_SENTENCE}")
    );
    // A stop by the harness whose first sentence is closed keeps its label when its last sentence is a question.
    let stop =
        format!("{HARNESS_STOP_PREFIX} 3 rounds changed no file. Its words: which database?");
    assert_eq!(
        snapshot_detail(&stop).await,
        format!("{stop} {SNAPSHOT_SENTENCE}")
    );
    // One whose only sentence is a question keeps the period that the label rule ends its reason at.
    let stop = format!("{HARNESS_STOP_PREFIX} which database?");
    let d = snapshot_detail(&stop).await;
    assert_eq!(d, format!("{stop}. {SNAPSHOT_SENTENCE}"));
    assert_eq!(
        DirectOutcome::StoppedOther.label_for(Some(&d)),
        "Cline stopped: the harness ended the run (which database?)"
    );
}

// ---- a long detail that gives way to the longest notice ---------------------------------------------------------------------------

/// The validator's answer that gives the longest notice of what a zip holds, and that notice.
fn longest_zip_answer() -> (Value, String) {
    let deep = "deep/".repeat(30);
    let workflow = format!(".github/workflows/{deep}ci.yml");
    let buildspec = format!("{deep}buildspec.yml");
    let notice = zip_holds(
        &[workflow.clone(), WORKFLOW.to_string()],
        std::slice::from_ref(&buildspec),
    )
    .unwrap();
    let found = json!({"pass": true, "violations": [], "findings": [
        {"rule": "workflow-file", "path": workflow, "detail": "reported"},
        {"rule": "workflow-file", "path": WORKFLOW, "detail": "reported"},
        {"rule": "buildspec", "path": buildspec, "detail": "reported"}]});
    (found, notice)
}

/// The detail of `run.completed` for a run of `outcome` whose session left `detail` and its final bundle, delivered with what the
/// validator found.
async fn completed_detail(outcome: DirectOutcome, detail: &str, validated: Value) -> String {
    let mem = started().await;
    mem.put_bundle();
    let mut s = summary(outcome, Some("m"), true);
    s.detail = Some(detail.into());
    s.label = outcome.label_for(s.detail.as_deref());
    mem.put_summary(&s);
    let p = plan(&mem, json!({"turn": turn_output(true), "failure": {}})).await;
    assert_eq!(p["detail"], json!(detail), "{p}");
    mem.clear_events();
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated,
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let card = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .map(|(_, v)| v)
        .expect("run.completed");
    let d = card["detail"].as_str().unwrap().to_string();
    assert_eq!(card["label"], json!(outcome.label_for(Some(&d))), "{card}");
    assert!(d.chars().count() <= MAX_DIRECT_DETAIL_CHARS, "{d}");
    d
}

/// Asserts that `head` is the start of `whole` and ends at a whole word of it, and that it keeps more than 400 characters.
fn assert_ends_at_a_word(head: &str, whole: &str, d: &str) {
    assert!(
        whole.starts_with(head),
        "the text before the notice is the head of the detail: {d}"
    );
    let next = whole[head.len()..].chars().next();
    let inside = next.is_some_and(char::is_alphanumeric)
        && head.chars().next_back().is_some_and(char::is_alphanumeric);
    assert!(
        !inside,
        "the text before the notice ends inside a word ({:?} is followed by {next:?}): {d}",
        &head[head.len().saturating_sub(12)..]
    );
    assert!(
        head.chars().count() > 400,
        "a long head is kept: {} characters: {d}",
        head.chars().count()
    );
}

#[tokio::test]
async fn i906_a_long_detail_gives_way_to_the_longest_notice_at_a_word() {
    let (found, notice) = longest_zip_answer();
    // Words of nine letters behind a first word of 1 to 10 letters: for nine of the ten a cut at a character falls inside a word.
    for k in 1..=10 {
        let words = format!("{} {}", "q".repeat(k), "abcdefghi ".repeat(100));
        let detail: String = words.chars().take(MAX_DIRECT_DETAIL_CHARS).collect();
        let detail = detail.trim_end();
        let d = completed_detail(DirectOutcome::StoppedSilence, detail, found.clone()).await;
        let head = d
            .strip_suffix(notice.as_str())
            .and_then(|h| h.strip_suffix(". "))
            .unwrap_or_else(|| panic!("the notice ends the detail: {d}"));
        assert_ends_at_a_word(head, detail, &d);
    }
}

#[tokio::test]
async fn i906_a_long_stop_by_the_harness_gives_way_to_the_longest_notice_at_a_word() {
    let (found, notice) = longest_zip_answer();
    let stop = format!("{HARNESS_STOP_PREFIX} {}", "abcdefghi ".repeat(100));
    let stop: String = stop.chars().take(MAX_DIRECT_DETAIL_CHARS).collect();
    let stop = stop.trim_end();
    let d = completed_detail(DirectOutcome::StoppedOther, stop, found).await;
    let head = d
        .strip_suffix(notice.as_str())
        .and_then(|h| h.strip_suffix(' '))
        .unwrap_or_else(|| panic!("the notice ends the detail: {d}"));
    // The stop is closed with a period when more text follows it.
    let head = head.strip_suffix('.').unwrap_or(head);
    assert_ends_at_a_word(head, stop, &d);
}

// ---- the error of a turn as agentd joins it now -------------------------------------------------------------------------------------

#[tokio::test]
async fn i906_a_turn_error_that_agentd_joined_as_sentences_reaches_the_detail_as_it_is() {
    // agentd's `compose_error` joins with one space after a sentence end and "; " after any other part; joined again, it stays as it is.
    let error = format!(
        "{HARNESS_STOP_PREFIX} 5 rounds in a row changed no file. summary.json was not uploaded: AccessDenied; the checkout was not tidied"
    );
    let mem = started().await;
    mem.put_bundle();
    let mut turn = turn_output(true);
    turn["error"] = json!(error);
    let p = plan(&mem, json!({"turn": turn, "failure": {}})).await;
    assert_eq!(p["outcome"], json!("stopped_session_lost"), "{p}");
    assert_eq!(
        p["detail"],
        json!(format!("the session wrote no summary ({error})")),
        "{p}"
    );
}
