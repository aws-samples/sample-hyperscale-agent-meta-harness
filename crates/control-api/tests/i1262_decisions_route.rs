//! Issue 1262: `GET /v1/decisions`, the open decision records of the caller's runs. The stage reads, for each of the caller's runs, the
//! one item that holds the newest records the run's agent posted (`RUN#<run>` / `DECISIONS#direct`) and never a copy of the work tree; it
//! answers the open records, needed-by time first, and another caller's run lists nothing. A record moves no run.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, World, get_logged, run_item};
use harness_protocol::decisions::{
    CUT_MARKER, DecisionFile, DecisionRecordsPayload, DecisionsItem, MAX_RECORD_BYTES, bounded,
};
use serde_json::{Value, json};

const MINE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const THEIRS: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";

fn record(question: &str, needed_by: &str) -> String {
    format!(
        "Question: {question}\nOptions:\n- a: one way\n- b: the other way\nPick: a\nNeeded by: {needed_by}\nWithout an answer: the run keeps a\n"
    )
}

fn item(run: &str, files: Vec<(String, Vec<u8>)>) -> DecisionsItem {
    DecisionsItem {
        run_id: run.into(),
        agent_id: "direct".into(),
        event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X3Z".into(),
        records: bounded(files),
    }
}

fn world() -> World {
    let w = World::new();
    w.add_run(run_item(
        MINE,
        ME,
        "active",
        "2026-12-09T10:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    w.add_run(run_item(
        THEIRS,
        OTHER,
        "active",
        "2026-12-09T11:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    w.decisions.lock().unwrap().insert(
        MINE.into(),
        item(
            MINE,
            vec![
                (
                    ".ham/decisions/later.md".into(),
                    record("Which market first?", "2026-12-11T09:00Z").into_bytes(),
                ),
                (
                    ".ham/decisions/done.md".into(),
                    format!(
                        "{}Answer: b\n",
                        record("Keep the old API?", "2026-12-10T09:00Z")
                    )
                    .into_bytes(),
                ),
                (
                    ".ham/decisions/sooner.md".into(),
                    record("Which account pays?", "2026-12-10T12:00Z").into_bytes(),
                ),
            ],
        ),
    );
    w.decisions.lock().unwrap().insert(
        THEIRS.into(),
        item(
            THEIRS,
            vec![(
                ".ham/decisions/x.md".into(),
                record("Not yours", "2026-12-10T00:00Z").into_bytes(),
            )],
        ),
    );
    w
}

fn rows(body: &Value) -> Vec<(String, String, String)> {
    body["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["runId"].as_str().unwrap().to_string(),
                r["path"].as_str().unwrap().to_string(),
                r["neededBy"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn i1262_two_open_records_are_listed_needed_by_first_and_the_answered_one_is_not() {
    let w = world();
    // Every object read of the bucket fails: the list needs none (no copy of the work tree is read).
    w.objects_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, body, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        rows(&body),
        vec![
            (
                MINE.into(),
                ".ham/decisions/sooner.md".into(),
                "2026-12-10T12:00Z".into()
            ),
            (
                MINE.into(),
                ".ham/decisions/later.md".into(),
                "2026-12-11T09:00Z".into()
            ),
        ]
    );
    let first = &body["decisions"][0];
    assert_eq!(first["question"], "Which account pays?");
    assert_eq!(first["pick"], "a");
    assert_eq!(first["withoutAnswer"], "the run keeps a");
    assert_eq!(first["runStatus"], "active");
    // One item read per run of the caller, and the run untouched.
    assert_eq!(w.count("decisions_of"), 1);
    assert_eq!(
        w.runs.lock().unwrap()[MINE].status,
        harness_protocol::goal::GoalStatus::Active
    );
    assert!(
        w.events.lock().unwrap().is_empty(),
        "a list call writes no event"
    );
}

#[tokio::test]
async fn i1262_another_callers_run_lists_nothing() {
    let w = world();
    w.decisions.lock().unwrap().remove(MINE);
    let (status, body, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["decisions"], json!([]));
    assert_eq!(
        w.count(&format!("decisions_of {THEIRS}")),
        0,
        "the other caller's run is not read"
    );
    let (_, theirs, _) = get_logged(&w, OTHER, "/v1/decisions", &[]).await;
    assert_eq!(
        rows(&theirs),
        vec![(
            THEIRS.into(),
            ".ham/decisions/x.md".into(),
            "2026-12-10T00:00Z".into()
        )]
    );
}

#[tokio::test]
async fn i1262_a_record_over_the_bound_is_cut_with_a_marker_and_an_unreadable_run_makes_the_answer_partial()
 {
    let w = world();
    let long = format!(
        "{}{}",
        record("A long one?", "2026-12-10T08:00Z"),
        "y".repeat(MAX_RECORD_BYTES * 3)
    );
    w.decisions.lock().unwrap().insert(
        MINE.into(),
        item(
            MINE,
            vec![(".ham/decisions/long.md".into(), long.into_bytes())],
        ),
    );
    let (_, body, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(body["decisions"][0]["cut"], true, "{body}");
    assert_eq!(body["decisions"][0]["question"], "A long one?");
    let stored: &DecisionFile = &w.decisions.lock().unwrap()[MINE].records.records[0].clone();
    assert!(stored.text.ends_with(CUT_MARKER));
    *w.decisions_down_for.lock().unwrap() = Some(MINE.into());
    let (status, body, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(status, 200);
    assert_eq!(body["decisions"], json!([]));
    assert_eq!(body["partial"], true);
    let _ = DecisionRecordsPayload::default();
}
