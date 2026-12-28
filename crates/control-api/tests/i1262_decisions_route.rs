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

/// A run of `ME` with `records` open records, the `n`th by age.
fn add(w: &World, n: usize, records: usize) -> String {
    let id = format!("01K5ZQ4T8M3N6P7R9S0V1W{n:04}");
    let at = "2026-12-01T10:00:00Z";
    w.add_run(run_item(&id, ME, "active", at, json!({"mode": "s3-only"})));
    let files = (0..records)
        .map(|i| {
            let text = record("Which?", "2026-12-10T12:00Z");
            (format!(".ham/decisions/{i}.md"), text.into_bytes())
        })
        .collect();
    w.decisions
        .lock()
        .unwrap()
        .insert(id.clone(), item(&id, files));
    id
}

/// Issue 1536: runs that one call left out are what the call with its `nextToken` reads, so asking again reaches the rest.
#[tokio::test]
async fn i1536_the_next_call_reads_the_runs_the_first_one_left_out() {
    let w = World::new();
    let oldest = add(&w, 0, 1);
    for n in 1..=1000 {
        add(&w, n, 0);
    }
    let newest = format!("01K5ZQ4T8M3N6P7R9S0V1W{:04}", 1000);
    *w.decisions_down_for.lock().unwrap() = Some(newest);
    let (_, first, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(first["decisions"], json!([]));
    assert_eq!(first["partial"], true, "an older client says so too");
    assert_eq!(first["runsUnread"], true, "one of them failed: {first}");
    let token = first["nextToken"].as_str().expect("a token").to_string();
    let (_, rest, _) = get_logged(&w, ME, "/v1/decisions", &[("nextToken", &token)]).await;
    assert_eq!(rows(&rest)[0].0, oldest);
    assert_eq!(rest.get("partial"), None, "nothing is left: {rest}");
    assert_eq!(rest.get("nextToken"), None);
    let (status, body, _) = get_logged(&w, OTHER, "/v1/decisions", &[("nextToken", &token)]).await;
    assert_eq!((status, &body["code"]), (400, &json!("bad-request")));
}

/// Issue 1536: an answer that has enough rows ends at a page of runs and cuts no row, so the two calls hold every record once.
#[tokio::test]
async fn i1536_no_row_is_cut_when_there_are_more_than_one_answer_holds() {
    let w = World::new();
    for n in 0..150 {
        add(&w, n, 3);
    }
    let (_, first, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    let token = first["nextToken"].as_str().expect("a token").to_string();
    let (_, rest, _) = get_logged(&w, ME, "/v1/decisions", &[("nextToken", &token)]).await;
    let mut all = rows(&first);
    all.extend(rows(&rest));
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 450);
}

/// Issue 1536: a call whose reads are slow ends after the eight reads it is on, inside a page, and the next call reads on from there; a
/// page of slow reads could else take longer than the function may.
#[tokio::test]
async fn i1536_a_slow_table_ends_the_call_inside_a_page_and_the_next_call_reads_on() {
    let w = World::new();
    let oldest = add(&w, 0, 1);
    for n in 1..100 {
        add(&w, n, 0);
    }
    let newest = add(&w, 100, 1);
    let nap = control_api::run_index::SCAN_BUDGET + std::time::Duration::from_millis(100);
    *w.decisions_slow_for.lock().unwrap() = Some((newest.clone(), nap));
    let (_, first, _) = get_logged(&w, ME, "/v1/decisions", &[]).await;
    assert_eq!(w.count("decisions_of"), 8, "one group of reads: {first}");
    assert_eq!(rows(&first).len(), 1, "{first}");
    assert_eq!(rows(&first)[0].0, newest, "the slow read is kept");
    assert_eq!(first["partial"], true);
    let token = first["nextToken"].as_str().expect("a token").to_string();
    let (_, rest, _) = get_logged(&w, ME, "/v1/decisions", &[("nextToken", &token)]).await;
    assert_eq!(rows(&rest)[0].0, oldest);
    assert_eq!(rest.get("nextToken"), None);
    assert_eq!(w.count("decisions_of"), 101, "each run is read once");
}
