//! Issue 1359: the wall time of a run that used more than one session is the whole run's, from the start of its first session (the Turn
//! item `start-session` wrote for session 1) to the plan of its delivery, in the pull request and in EVIDENCE.md. The pull request labels the
//! last session's own time (the summary's `timing.wallS`) as such. A run of one session keeps the session's own time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{DirectOutcome, s3};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// One of the issue's runs: 10 h 13 min 39 s from its creation to its pull request.
const WHOLE_S: u64 = 36_819;
/// The same run's pull request said "Wall time 2h 24m 8s.": the last session's own time.
const LAST_S: u64 = 8_648;

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A repository run whose session 1 started `WHOLE_S` seconds before the plan (the fake clock stands at `T0`) and whose session 2 was
/// invoked too, so the plan counts 2 sessions.
async fn two_sessions() -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t1", "staged": staged()}),
    )
    .await
    .unwrap();
    let mut turns = mem.0.turns.lock().unwrap();
    let first = turns.get_mut(&("direct".to_string(), 1)).unwrap();
    first.started_at_ms = Some(T0 - WHOLE_S * 1000);
    let mut second = first.clone();
    second.n = 2;
    second.started_at_ms = Some(T0 - (LAST_S + 60) * 1000);
    second.invoked_at = Some("2026-10-13T18:00:01Z".into());
    turns.insert(("direct".to_string(), 2), second);
    drop(turns);
    mem
}

/// Session 2 ended with its summary (wall time `LAST_S`) and its final bundle.
fn with_summary(mem: &Mem) -> Value {
    let bundle2 = format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 2));
    mem.put_bundle_t(2);
    let mut s2 = summary(DirectOutcome::ReportedDone, Some("Added pct."), true);
    s2.turn = 2;
    s2.git.bundle_uri = Some(bundle2.clone());
    s2.timing.wall_s = LAST_S;
    mem.put_summary_t(2, &s2);
    let mut turn = turn_output(true);
    turn["turn"] = json!(2);
    turn["bundleUri"] = json!(bundle2);
    json!({"turn": turn, "failure": {}})
}

/// Session 2 ended with no summary and no bundle: only its last saved copy is there.
fn without_summary(mem: &Mem) -> Value {
    mem.put_snapshot_t(2, HEAD);
    let mut turn = turn_output(false);
    turn["turn"] = json!(2);
    json!({"turn": turn, "failure": {}})
}

async fn plan(mem: &Mem, session: &Value, slice: u32) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session, "loop": {"slice": slice}}),
    )
    .await
    .unwrap()
}

/// The second line of the description: the run line.
fn run_line(p: &Value) -> String {
    let d = p["pushPr"]["description"]
        .as_str()
        .unwrap_or_else(|| panic!("no description: {p}"));
    d.lines().nth(1).unwrap().to_string()
}

#[tokio::test]
async fn i1359_a_run_of_two_sessions_shows_the_whole_time_and_labels_the_last_session() {
    let mem = two_sessions().await;
    let session = with_summary(&mem);
    let p = plan(&mem, &session, 2).await;
    assert_eq!(p["sessions"], json!(2), "{p}");
    let line = run_line(&p);
    assert!(
        line.ends_with(" Wall time 10h 13m 39s over 2 sessions (last session 2h 24m 8s)."),
        "TRIGGER PRESENT: the run line shows the last session's time as the run's: {line}"
    );
    assert_eq!(
        p["package"]["direct"]["wallS"],
        json!(WHOLE_S),
        "TRIGGER PRESENT: the package carries the last session's time: {}",
        p["package"]["direct"]
    );
}

#[tokio::test]
async fn i1359_evidence_md_of_a_run_of_two_sessions_has_the_whole_time_in_its_wall_time_row() {
    let mem = two_sessions().await;
    let session = with_summary(&mem);
    let p = plan(&mem, &session, 2).await;
    let req: PackageRequest = serde_json::from_value(p["package"].clone()).unwrap();
    let md = render_evidence(&req);
    assert!(
        md.lines().any(|l| l == "| Wall time | 10h 13m 39s |"),
        "TRIGGER PRESENT: EVIDENCE.md has no whole-run Wall time row:\n{md}"
    );
}

#[tokio::test]
async fn i1359_a_run_of_two_sessions_with_no_summary_shows_the_whole_time() {
    let mem = two_sessions().await;
    let session = without_summary(&mem);
    let p = plan(&mem, &session, 2).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["sessions"], json!(2), "{p}");
    let line = run_line(&p);
    assert!(
        line.ends_with(" Wall time 10h 13m 39s over 2 sessions."),
        "TRIGGER PRESENT: the run line of a run with no summary shows no whole time: {line}"
    );
    assert_eq!(p["package"]["direct"]["wallS"], json!(WHOLE_S), "{p}");
}

#[tokio::test]
async fn i1359_a_second_plan_of_the_same_run_gives_the_same_line_and_number() {
    let mem = two_sessions().await;
    let session = with_summary(&mem);
    let first = plan(&mem, &session, 2).await;
    // The retry comes ten minutes later: the decision's time, read back, stays the end of the whole time.
    mem.set_now_ms(T0 + 600_000);
    let again = plan(&mem, &session, 2).await;
    assert_eq!(run_line(&again), run_line(&first));
    assert_eq!(
        again["package"]["direct"]["wallS"],
        first["package"]["direct"]["wallS"]
    );
    assert!(
        run_line(&again).contains("Wall time 10h 13m 39s over 2 sessions"),
        "TRIGGER PRESENT: {}",
        run_line(&again)
    );
    assert_eq!(again["package"]["direct"]["wallS"], json!(WHOLE_S));
}

/// Guard (passes on the base too): a run of one session keeps the session's own time, in the same words as before.
#[tokio::test]
async fn i1359_a_run_of_one_session_keeps_the_session_time() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("m"), true));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.0
        .turns
        .lock()
        .unwrap()
        .get_mut(&("direct".to_string(), 1))
        .unwrap()
        .started_at_ms = Some(T0 - WHOLE_S * 1000);
    let p = plan(&mem, &json!({"turn": turn_output(true), "failure": {}}), 1).await;
    assert_eq!(p["sessions"], json!(1), "{p}");
    let line = run_line(&p);
    assert!(line.ends_with(" Wall time 1h 2m 11s."), "{line}");
    assert!(!line.contains("session"), "{line}");
    assert_eq!(p["package"]["direct"]["wallS"], json!(3_731));
}

/// Session 1's Turn item holds its start only as the second of `startedAt` (an item from before `startedAtMs`): the whole time still
/// comes from it.
#[tokio::test]
async fn i1359_a_first_session_item_with_only_its_start_second_still_gives_the_whole_time() {
    let mem = two_sessions().await;
    {
        let mut turns = mem.0.turns.lock().unwrap();
        let first = turns.get_mut(&("direct".to_string(), 1)).unwrap();
        first.started_at_ms = None;
        first.started_at = dispatcher::items::rfc3339(T0 / 1000 - WHOLE_S);
    }
    let session = with_summary(&mem);
    let p = plan(&mem, &session, 2).await;
    let line = run_line(&p);
    assert!(
        line.ends_with(" Wall time 10h 13m 39s over 2 sessions (last session 2h 24m 8s)."),
        "{line}"
    );
    assert_eq!(p["package"]["direct"]["wallS"], json!(WHOLE_S));
}

/// No start of session 1 is recorded (no Turn item): the run keeps the last session's own time and the words of a run of one session.
#[tokio::test]
async fn i1359_a_run_whose_first_session_has_no_start_keeps_the_last_session_time() {
    let mem = two_sessions().await;
    mem.0
        .turns
        .lock()
        .unwrap()
        .remove(&("direct".to_string(), 1));
    let session = with_summary(&mem);
    let p = plan(&mem, &session, 2).await;
    assert_eq!(p["sessions"], json!(2), "{p}");
    let line = run_line(&p);
    assert!(line.ends_with(" Wall time 2h 24m 8s."), "{line}");
    assert!(!line.contains("sessions"), "{line}");
    assert_eq!(p["package"]["direct"]["wallS"], json!(LAST_S));
}

/// The plan's own record (`evidence/direct.json`, which the zip holds) is not changed: its summary keeps the last session's own time.
#[tokio::test]
async fn i1359_the_plan_record_keeps_the_last_session_summary_time() {
    let mem = two_sessions().await;
    let session = with_summary(&mem);
    plan(&mem, &session, 2).await;
    let record: Value = serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).unwrap()).unwrap();
    assert_eq!(
        record["summary"]["timing"]["wallS"],
        json!(LAST_S),
        "{record}"
    );
    assert!(record.get("wallS").is_none(), "{record}");
}

/// The words: a count of one session reads as a run of one session, whatever the last session's time.
#[test]
fn i1359_a_count_of_one_session_reads_the_words_of_one_session() {
    use harness_protocol::common::Engine;
    use run_session::text::{self, PrFacts};
    let facts = |sessions: Option<u32>| PrFacts {
        run_id: RUN,
        engine: Engine::CLINE,
        outcome: DirectOutcome::ReportedDone,
        model_id: MODEL,
        wall_s: Some(WHOLE_S),
        sessions,
        last_session_s: Some(LAST_S),
        message: None,
        message_before_review: None,
        detail: None,
        from_snapshot: false,
        read_back: false,
        snapshot_at: None,
        continues: None,
        starter: None,
        records_commit: None,
        started_from: None,
        review: None,
        switched: None,
        committed_by_harness: false,
    };
    let one = text::description(&facts(Some(1)));
    assert!(
        one.lines()
            .nth(1)
            .unwrap()
            .ends_with(" Wall time 10h 13m 39s."),
        "{one}"
    );
    let three = text::description(&facts(Some(3)));
    assert!(
        three
            .lines()
            .nth(1)
            .unwrap()
            .ends_with(" Wall time 10h 13m 39s over 3 sessions (last session 2h 24m 8s)."),
        "{three}"
    );
}
