//! Issue 1477: the run list and the run read carry a run's open decision question (`needsInput`), also for the oldest of 20 active rows,
//! whose tail read is in the third chunk of the list's eight-wide reads, and drop it once the run's events close it. The run stays
//! `active` in every case, so only the events decide: `input-closed` (how `expired`, the end of the window) and an `input-received` that
//! answers it close it; an `input-received` with action `finish` alone does not (the run still has to stop), and the `input-closed` how
//! `finish` that follows closes it. A non-blocking `needs-input` (an outage notice) is never a question. These are regression pins of the
//! service as it was when the issue was filed: no product code changed with them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, get, message, progress, run_item, ulid};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// Active runs on the list besides the one that asks.
const OTHERS: u64 = 19;

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn utc(unix: u64) -> String {
    control_api::ids::rfc3339(unix)
}

/// The run that asks: created before every other run, so it is the last row of the list.
fn asking_run() -> String {
    ulid(14_770)
}

/// The question's request id, which is its event id: after the run's message and its decision records.
fn request() -> String {
    ulid(14_773)
}

fn expires() -> String {
    utc(now_s() + 600)
}

/// The engine's decision records, posted before it stopped on the choice.
fn decision_records(run: &str, id: &str, ts: &str) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.into(),
        run_id: run.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 1,
        ts: ts.into(),
        event_type: EventType::DecisionRecords,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({"records": [{"path": ".ham/decisions/export-format.md",
                "text": "Question: CSV or JSON first?\nOptions: CSV, JSON\nPick: CSV\n"}]}),
        },
    }
}

/// A `needs-input` of the direct agent with reason `decision`, as agentd writes a question on a choice (issue 1338).
fn decision_question(run: &str, id: &str, ts: &str, blocking: bool) -> Envelope {
    progress(
        run,
        id,
        ts,
        json!({
            "turn": 1, "kind": "needs-input", "text": "Needs your input: Cline asks you to choose", "requestId": id, "n": 1,
            "reason": "decision", "title": "Cline asks you to choose", "stopOutcome": "stopped_no_changes",
            "lastMessage": "Which format first?", "files": [], "filesTotal": 0, "blocking": blocking,
            "options": ["continue_with_prompt", "new_session_with_prompt", "finish"], "models": [],
            "question": "Answer with ham say, or finish the run.", "recommended": null, "canContinue": true,
            "waitS": 600, "expiresAt": expires()
        }),
    )
}

/// A list of 20 active runs of the caller; the oldest holds the decision records and then the question.
fn world() -> World {
    let w = World::new();
    let run = asking_run();
    let base = now_s() - 7_200;
    w.add_run(run_item(
        &run,
        ME,
        "active",
        &utc(base),
        json!({"mode": "s3-only"}),
    ));
    for n in 1..=OTHERS {
        let id = ulid(14_800 + n);
        w.add_run(run_item(
            &id,
            ME,
            "active",
            &utc(base + 60 * n),
            json!({"mode": "s3-only"}),
        ));
        w.add_events([message(
            &id,
            &ulid(15_000 + n),
            &utc(now_s() - 30),
            "working",
        )]);
    }
    w.add_events([
        message(
            &run,
            &ulid(14_771),
            &utc(now_s() - 300),
            "comparing the formats",
        ),
        decision_records(&run, &ulid(14_772), &utc(now_s() - 200)),
    ]);
    w
}

/// [`world`] with the blocking decision question asked.
fn asked() -> World {
    let w = world();
    w.add_events([decision_question(
        &asking_run(),
        &request(),
        &utc(now_s() - 120),
        true,
    )]);
    w
}

/// An event of the direct agent about the question, written after it (`n` orders it).
fn about_the_question(kind: &str, n: u64, extra: Value) -> Envelope {
    let mut value = json!({"turn": 1, "kind": kind, "requestId": request()});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        value[k] = x;
    }
    progress(&asking_run(), &ulid(n), &utc(now_s() - 60), value)
}

/// The run's row of `GET /v1/runs` and its summary of `GET /v1/runs/{runId}`.
async fn both(w: &World) -> (Value, Value) {
    let run = asking_run();
    let (status, list) = get(w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{list}");
    let rows = list["runs"].as_array().unwrap();
    assert_eq!(rows.len(), 20, "{list}");
    assert!(
        rows.iter().all(|r| r["status"] == "active"),
        "every row stays active: {list}"
    );
    assert_eq!(
        rows.last().unwrap()["runId"],
        json!(run),
        "the run that asks is the oldest row"
    );
    let row = rows.last().unwrap().clone();
    let (status, one) = get(w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["summary"]["status"], "active", "{one}");
    (row, one["summary"].clone())
}

/// Both reads carry the decision question.
fn carries(row: &Value, summary: &Value) {
    for (route, v) in [("GET /v1/runs", row), ("GET /v1/runs/{runId}", summary)] {
        let n = &v["needsInput"];
        assert_eq!(n["requestId"], json!(request()), "TRIGGER {route}: {v}");
        assert_eq!(n["reason"], "decision", "{route}: {v}");
        assert_eq!(n["title"], "Cline asks you to choose", "{route}: {v}");
        assert!(
            n["expiresAt"]
                .as_str()
                .is_some_and(harness_protocol::common::is_utc_timestamp),
            "{route}: {v}"
        );
    }
}

/// Neither read carries a question.
fn carries_none(row: &Value, summary: &Value) {
    assert!(
        row.get("needsInput").is_none(),
        "TRIGGER GET /v1/runs: {row}"
    );
    assert!(
        summary.get("needsInput").is_none(),
        "TRIGGER GET /v1/runs/{{runId}}: {summary}"
    );
}

#[tokio::test]
async fn i1477_the_oldest_of_twenty_active_rows_carries_its_decision_question() {
    let w = asked();
    let (row, summary) = both(&w).await;
    carries(&row, &summary);
    // The question is the run's own: no other row of the list carries one.
    let (_, list) = get(&w, ME, "/v1/runs", &[]).await;
    let marked: Vec<&Value> = list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r.get("needsInput").is_some())
        .collect();
    assert_eq!(marked.len(), 1, "{list}");
}

#[tokio::test]
async fn i1477_the_close_at_the_end_of_the_window_drops_it() {
    let w = asked();
    let (row, summary) = both(&w).await;
    carries(&row, &summary);
    w.add_events([about_the_question(
        "input-closed",
        14_774,
        json!({"how": "expired", "waitedS": 600}),
    )]);
    let (row, summary) = both(&w).await;
    carries_none(&row, &summary);
}

#[tokio::test]
async fn i1477_an_answer_drops_it() {
    let w = asked();
    w.add_events([about_the_question(
        "input-received",
        14_774,
        json!({"action": "continue_with_prompt", "textBytes": 12}),
    )]);
    let (row, summary) = both(&w).await;
    carries_none(&row, &summary);
}

#[tokio::test]
async fn i1477_finish_keeps_it_until_its_close() {
    let w = asked();
    w.add_events([about_the_question(
        "input-received",
        14_774,
        json!({"action": "finish", "textBytes": 0}),
    )]);
    let (row, summary) = both(&w).await;
    carries(&row, &summary);
    w.add_events([about_the_question(
        "input-closed",
        14_775,
        json!({"how": "finish", "waitedS": 30}),
    )]);
    let (row, summary) = both(&w).await;
    carries_none(&row, &summary);
}

#[tokio::test]
async fn i1477_a_notice_that_does_not_block_is_no_question() {
    let w = world();
    w.add_events([decision_question(
        &asking_run(),
        &request(),
        &utc(now_s() - 120),
        false,
    )]);
    let (row, summary) = both(&w).await;
    carries_none(&row, &summary);
}

/// Review of issue 1477: the list goes by the run's events alone, so a question whose window has passed and whose close is not recorded
/// yet is still listed (the user guide tells a script to compare `expiresAt` with its own clock).
#[tokio::test]
async fn i1477_a_passed_window_without_its_close_is_still_listed() {
    let w = world();
    let passed = utc(now_s() - 600);
    let mut late = decision_question(&asking_run(), &request(), &utc(now_s() - 1_200), true);
    if let Payload::Inline { value } = &mut late.payload {
        value["expiresAt"] = json!(passed);
    }
    w.add_events([late]);
    let (row, summary) = both(&w).await;
    carries(&row, &summary);
    assert_eq!(row["needsInput"]["expiresAt"], json!(passed), "{row}");
}
