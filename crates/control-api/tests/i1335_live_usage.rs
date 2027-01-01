//! Issue 1335: the tokens of a turn that is still open. worker-api keeps the newest figure a heartbeat reported as the Turn item's
//! `liveUsage`; every reader counts a turn with `TurnItem::counted_usage` (its `usage`, else its `liveUsage`). The run's detail counts a
//! live turn in `cost`, `tokensUsed` and `costUsd` and fills `summary.usage` of an active run; `GET /v1/runs` fills `usage` of an active
//! row from one Turn-items read of all active rows (none for an ended row; a failed read leaves the member out with a log line); `GET
//! /v1/costs` counts the live tokens and marks `active` the rows that hold an active run whose live turn is still open. With no
//! `liveUsage` stored every answer is the one of 1.89.0.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, agent_item, get_logged, run_item};
use harness_protocol::store::TurnItem;
use serde_json::{Value, json};

const ACTIVE: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const DONE: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J6";

fn counts(input: u64, output: u64, read: u64, write: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheWriteInputTokens": write})
}

/// Turn `n` of `run` with `members` (`usage`, `liveUsage`, `endedAt`, `lostAt`).
fn turn(run: &str, n: u32, members: Value) -> TurnItem {
    let mut v = json!({
        "runId": run, "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": "2026-12-12T14:57:00Z",
        "rulesDigest": "", "version": 1
    });
    for (k, x) in members.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// A run of mine on Sonnet with `status` and `turns`.
fn seed(w: &World, run: &str, status: &str, created: &str, turns: Vec<TurnItem>) {
    w.add_run(run_item(
        run,
        ME,
        status,
        created,
        json!({"mode": "s3-only"}),
    ));
    let mut a = agent_item(
        run,
        SONNET,
        if status == "active" {
            "running"
        } else {
            "stopped"
        },
    );
    a.model_id = SONNET.into();
    w.agents.lock().unwrap().push(a);
    w.turns.lock().unwrap().extend(turns);
}

/// The 1.89.0 world: an ended run with a reported turn and an active run whose open turn has no figure yet.
fn world_1_89() -> World {
    let w = World::new();
    seed(
        &w,
        DONE,
        "complete",
        "2026-12-12T09:00:00Z",
        vec![turn(
            DONE,
            1,
            json!({"usage": counts(100, 200, 3000, 400), "endedAt": "2026-12-12T10:00:00Z"}),
        )],
    );
    seed(
        &w,
        ACTIVE,
        "active",
        "2026-12-12T14:57:00Z",
        vec![turn(ACTIVE, 1, json!({}))],
    );
    w
}

/// The world after the active run's heartbeat reported a figure: `liveUsage` on its open turn.
fn world_live() -> World {
    let w = World::new();
    seed(
        &w,
        DONE,
        "complete",
        "2026-12-12T09:00:00Z",
        vec![turn(
            DONE,
            1,
            json!({"usage": counts(100, 200, 3000, 400), "endedAt": "2026-12-12T10:00:00Z"}),
        )],
    );
    seed(
        &w,
        ACTIVE,
        "active",
        "2026-12-12T14:57:00Z",
        vec![turn(
            ACTIVE,
            1,
            json!({"liveUsage": counts(10, 20, 3_000_000, 40_000)}),
        )],
    );
    w
}

fn row<'a>(rows: &'a Value, key: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key || r["runId"] == key)
        .unwrap_or_else(|| panic!("no row {key} in {rows}"))
}

#[tokio::test]
async fn i1335_the_detail_counts_the_live_turn_and_fills_the_summary_of_an_active_run() {
    let w = world_live();
    let (status, v, _) = get_logged(&w, ME, &format!("/v1/runs/{ACTIVE}"), &[]).await;
    assert_eq!(status, 200, "{v}");
    let all = 10 + 20 + 3_000_000 + 40_000;
    assert_eq!(v["tokensUsed"], all, "{v}");
    assert_eq!(
        v["cost"]["lines"][0]["usage"],
        counts(10, 20, 3_000_000, 40_000),
        "{v}"
    );
    assert!(v["costUsd"].as_f64().unwrap() > 0.0, "{v}");
    assert_eq!(v["cost"]["turnsWithoutUsage"], 0, "{v}");
    assert_eq!(
        v["summary"]["usage"],
        counts(10, 20, 3_000_000, 40_000),
        "{v}"
    );
    // An ended run's detail names no summary usage: the member is for active runs.
    let (_, done, _) = get_logged(&w, ME, &format!("/v1/runs/{DONE}"), &[]).await;
    assert!(done["summary"].get("usage").is_none(), "{done}");
    assert_eq!(done["tokensUsed"], 100 + 200 + 3000 + 400);
}

#[tokio::test]
async fn i1335_a_turn_with_both_counts_its_reported_usage() {
    let w = World::new();
    seed(
        &w,
        ACTIVE,
        "active",
        "2026-12-12T14:57:00Z",
        vec![turn(
            ACTIVE,
            1,
            json!({
                "usage": counts(500, 600, 7000, 800), "liveUsage": counts(1, 2, 3, 4), "endedAt": "2026-12-12T16:00:00Z"
            }),
        )],
    );
    let (_, v, _) = get_logged(&w, ME, &format!("/v1/runs/{ACTIVE}"), &[]).await;
    assert_eq!(v["tokensUsed"], 500 + 600 + 7000 + 800, "{v}");
    assert_eq!(v["summary"]["usage"], counts(500, 600, 7000, 800), "{v}");
}

/// The calls of `prefix` that name `run`.
fn reads_of(w: &World, prefix: &str, run: &str) -> usize {
    w.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with(prefix) && c.ends_with(run))
        .count()
}

#[tokio::test]
async fn i1335_the_run_list_fills_usage_of_an_active_row_from_one_turn_read_and_none_for_an_ended_row()
 {
    let w = world_live();
    let (status, v, logs) = get_logged(&w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{v} {logs:?}");
    assert_eq!(
        row(&v["runs"], ACTIVE)["usage"],
        counts(10, 20, 3_000_000, 40_000),
        "{v}"
    );
    assert!(
        row(&v["runs"], DONE).get("usage").is_none(),
        "an ended row carries none: {v}"
    );
    // One Turn-items read for the active row (the fake answers it through `run_usage`, the default of `turns_of`), none for the ended one.
    assert_eq!(
        reads_of(&w, "run_usage ", ACTIVE),
        1,
        "{:?}",
        w.calls.lock().unwrap()
    );
    assert_eq!(
        reads_of(&w, "run_usage ", DONE),
        0,
        "{:?}",
        w.calls.lock().unwrap()
    );
}

#[tokio::test]
async fn i1335_a_failed_turn_read_leaves_the_rows_usage_out_and_says_so() {
    let w = world_live();
    *w.usage_down_for.lock().unwrap() = Some(ACTIVE.to_string());
    let (status, v, logs) = get_logged(&w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert!(row(&v["runs"], ACTIVE).get("usage").is_none(), "{v}");
    assert_eq!(
        logs.iter()
            .filter(|l| l.starts_with(&format!("usage of run {ACTIVE}: ")))
            .count(),
        1,
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1335_the_costs_count_the_live_tokens_and_mark_the_rows_of_an_active_run() {
    let w = world_live();
    let (status, v, logs) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(status, 200, "{v} {logs:?}");
    let active = row(&v["byRun"], ACTIVE);
    assert_eq!(active["usage"], counts(10, 20, 3_000_000, 40_000), "{v}");
    assert_eq!(active["active"], true, "{v}");
    assert!(row(&v["byRun"], DONE).get("active").is_none(), "{v}");
    // The model row and the day row that hold the active run say so too; the day of the ended run alone does not.
    assert_eq!(row(&v["byModel"], SONNET)["active"], true, "{v}");
    assert_eq!(row(&v["byDay"], "2026-12-12")["active"], true, "{v}");
    // The live run is in a row, so neither count of what no row holds names it.
    assert!(v.get("runsWithoutUsage").is_none(), "{v}");
    assert!(v.get("sessionsWithoutUsage").is_none(), "{v}");
}

#[tokio::test]
async fn i1335_a_lost_live_turn_counts_and_marks_nothing_and_an_ended_run_marks_nothing() {
    let w = World::new();
    seed(
        &w,
        ACTIVE,
        "active",
        "2026-12-12T14:57:00Z",
        vec![turn(
            ACTIVE,
            1,
            json!({
                "liveUsage": counts(10, 20, 30, 40), "lostAt": "2026-12-12T16:00:00Z"
            }),
        )],
    );
    // A run that ended while its turn still holds only a live figure (no turn-complete came): counted, not active.
    seed(
        &w,
        DONE,
        "complete",
        "2026-12-11T09:00:00Z",
        vec![turn(DONE, 1, json!({"liveUsage": counts(1, 2, 3, 4)}))],
    );
    let (_, v, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(
        row(&v["byRun"], ACTIVE)["usage"],
        counts(10, 20, 30, 40),
        "{v}"
    );
    assert!(
        row(&v["byRun"], ACTIVE).get("active").is_none(),
        "a lost session marks nothing: {v}"
    );
    assert!(
        row(&v["byRun"], DONE).get("active").is_none(),
        "an ended run marks nothing: {v}"
    );
    assert!(
        v.to_string().find("\"active\"").is_none(),
        "no row is active: {v}"
    );
    let (_, detail, _) = get_logged(&w, ME, &format!("/v1/runs/{ACTIVE}"), &[]).await;
    assert_eq!(
        detail["tokensUsed"], 100,
        "the lost session's last figure is counted: {detail}"
    );
}

#[tokio::test]
async fn i1335_with_no_live_usage_stored_every_answer_is_the_one_of_1_89_0() {
    let w = world_1_89();
    let (_, runs, _) = get_logged(&w, ME, "/v1/runs", &[]).await;
    assert!(
        runs["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("usage").is_none()),
        "{runs}"
    );
    let (_, costs, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert!(!costs.to_string().contains("\"active\""), "{costs}");
    // The active run is in no row: it and its one session are counted as the base counts them.
    assert_eq!(costs["sessionsWithoutUsage"], 1, "{costs}");
    assert_eq!(costs["runsWithoutUsage"], 1, "{costs}");
    let (_, detail, _) = get_logged(&w, ME, &format!("/v1/runs/{ACTIVE}"), &[]).await;
    assert!(detail["summary"].get("usage").is_none(), "{detail}");
    assert_eq!(detail["tokensUsed"], 0, "{detail}");
    assert!(detail.get("cost").is_none(), "{detail}");
}

mod dynamo {
    use super::*;
    use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
    use aws_smithy_types::body::SdkBody;
    use control_api::aws::DynamoStore;
    use control_api::handler::Store;
    use harness_protocol::target::E2E_REGION;

    #[tokio::test]
    async fn i1335_the_turn_items_of_a_page_are_one_read_of_their_keys() {
        let item = json!({"PK": {"S": format!("RUN#{ACTIVE}")}, "SK": {"S": "TURN#direct#000001"}, "runId": {"S": ACTIVE},
            "agentId": {"S": "direct"}, "n": {"N": "1"}, "taskTokenCiphertext": {"S": "c"}, "startedAt": {"S": "2026-12-12T14:57:00Z"},
            "rulesDigest": {"S": "d"}, "version": {"N": "1"},
            "liveUsage": {"M": {"inputTokens": {"N": "10"}, "outputTokens": {"N": "20"}, "cacheReadInputTokens": {"N": "30"},
                                "cacheWriteInputTokens": {"N": "40"}}}});
        // The second session of the run has not started: the answer of its key holds no item.
        let page = json!({"Responses": [{"Item": item}, {}]}).to_string();
        let r = StaticReplayClient::new(vec![ReplayEvent::new(
            http::Request::builder()
                .uri("https://example.invalid/")
                .body(SdkBody::empty())
                .unwrap(),
            http::Response::builder()
                .status(200)
                .header("content-type", "application/x-amz-json-1.0")
                .body(SdkBody::from(page))
                .unwrap(),
        )]);
        let store = DynamoStore {
            client: aws_sdk_dynamodb::Client::from_conf(
                aws_sdk_dynamodb::Config::builder()
                    .behavior_version_latest()
                    .region(aws_sdk_dynamodb::config::Region::new(E2E_REGION))
                    .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
                    .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
                    .http_client(r.clone())
                    .build(),
            ),
            table: "hamh-direct-harness".into(),
        };
        let (turns, _) = store.turns_of(&[(ACTIVE.into(), 2)]).await.unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].live_usage.unwrap().cache_write_input_tokens, 40);
        let b: Vec<Value> = r
            .actual_requests()
            .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
            .collect();
        assert_eq!(b.len(), 1, "one read: {b:?}");
        let keys: Vec<&Value> = b[0]["TransactItems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| &g["Get"]["Key"])
            .collect();
        let key = |n: u32| json!({"PK": {"S": format!("RUN#{ACTIVE}")}, "SK": {"S": format!("TURN#direct#{n:06}")}});
        assert_eq!(keys, [&key(1), &key(2)]);
    }
}

#[tokio::test]
async fn i1335_a_turn_read_past_the_lists_deadline_leaves_usage_out_and_the_list_answers() {
    use chat_support::{deps, request};
    use control_api::run_index::Budgets;
    use std::time::{Duration, Instant};
    let w = world_live();
    // The Turn-items read of the active row (the fake's `turns_of` is `run_usage`) takes 5 s; the whole call may take 200 ms.
    *w.usage_sleep.lock().unwrap() = Duration::from_secs(5);
    let budgets = Budgets {
        scan: Duration::from_secs(8),
        total: Duration::from_millis(200),
    };
    let t = Instant::now();
    let (out, logs) = control_api::run_index::list_rows(
        &request(ME, "GET", "/v1/runs", &[], ""),
        ME,
        &deps(&w),
        budgets,
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.body);
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the read was waited for: {:?}",
        t.elapsed()
    );
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert!(row(&v["runs"], ACTIVE).get("usage").is_none(), "{v}");
    assert!(logs.iter().any(|l| l.contains("time budget")), "{logs:?}");
}

#[tokio::test]
async fn d1335pfix_a_late_turn_read_leaves_only_usage_out_and_the_rows_keep_their_session_facts() {
    use chat_support::{deps, question, request};
    use control_api::run_index::Budgets;
    use std::time::{Duration, Instant};
    // Two active rows, each with a live figure: one waits for the user's answer, the other's session has been silent for an hour.
    const WAITS: &str = ACTIVE;
    const SILENT: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J7";
    let w = world_live();
    seed(
        &w,
        SILENT,
        "active",
        "2026-12-12T15:00:00Z",
        vec![turn(SILENT, 1, json!({"liveUsage": counts(1, 2, 3, 4)}))],
    );
    let now = control_api::ids::now_rfc3339();
    let long_ago = control_api::ids::rfc3339(
        u64::try_from(harness_protocol::common::parse_utc_unix(&now).unwrap()).unwrap() - 3_600,
    );
    for a in w.agents.lock().unwrap().iter_mut() {
        a.heartbeat_at = Some(long_ago.clone());
    }
    w.add_events([question(
        WAITS,
        "01M7Q3K9T2B5C8D1E4F6G0H3K1",
        "2026-12-12T15:10:00Z",
    )]);
    // Every Turn-items read (the fake's `turns_of` is `run_usage`) takes 5 s; the whole call may take 2 s.
    *w.usage_sleep.lock().unwrap() = Duration::from_secs(5);
    let budgets = Budgets {
        scan: Duration::from_secs(8),
        total: Duration::from_secs(2),
    };
    let t = Instant::now();
    let (out, logs) = control_api::run_index::list_rows(
        &request(ME, "GET", "/v1/runs", &[], ""),
        ME,
        &deps(&w),
        budgets,
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.body);
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the read was waited for: {:?}",
        t.elapsed()
    );
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let (waits, silent) = (row(&v["runs"], WAITS), row(&v["runs"], SILENT));
    // The late read leaves the tokens out of both rows, and only them.
    assert!(waits.get("usage").is_none(), "{waits}");
    assert!(silent.get("usage").is_none(), "{silent}");
    assert_eq!(
        waits["needsInput"]["requestId"], "01M7Q3K9T2B5C8D1E4F6G0H3K1",
        "a late Turn read hid the open question: {waits} {logs:?}"
    );
    assert_eq!(
        silent["sessionSilentSince"],
        json!(long_ago),
        "a late Turn read hid the silent session: {silent} {logs:?}"
    );
    assert!(
        logs.iter().any(|l| l.contains("usage of run")),
        "one line says the usage was left out: {logs:?}"
    );
    assert!(
        !logs
            .iter()
            .any(|l| l.contains("needsInput of the remaining")),
        "the chunk's own deadline was not reached: {logs:?}"
    );
}

#[tokio::test]
async fn d1335pfix_the_tail_and_turn_reads_of_a_row_run_together() {
    use chat_support::{deps, question, request};
    use control_api::run_index::Budgets;
    use std::time::Duration;
    // Each shard read of the tail takes 1.2 s; a row with an open question reads two shards (the agent's and the harness's), 2.4 s. The
    // Turn read takes 0.9 s, within the deadline. The whole call may take 3 s: one after the other (3.3 s) the reads pass it and the
    // row loses every fact; side by side (2.4 s) the row keeps its question and its tokens.
    let w = world_live();
    w.add_events([question(
        ACTIVE,
        "01M7Q3K9T2B5C8D1E4F6G0H3K1",
        "2026-12-12T15:10:00Z",
    )]);
    *w.tail_sleep.lock().unwrap() = Duration::from_millis(1_200);
    *w.usage_sleep.lock().unwrap() = Duration::from_millis(900);
    let budgets = Budgets {
        scan: Duration::from_secs(8),
        total: Duration::from_secs(3),
    };
    let (out, logs) = control_api::run_index::list_rows(
        &request(ME, "GET", "/v1/runs", &[], ""),
        ME,
        &deps(&w),
        budgets,
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.body);
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let r = row(&v["runs"], ACTIVE);
    assert_eq!(
        r["needsInput"]["requestId"], "01M7Q3K9T2B5C8D1E4F6G0H3K1",
        "{r} {logs:?}"
    );
    assert_eq!(
        r["usage"],
        counts(10, 20, 3_000_000, 40_000),
        "the Turn read waited for the tail read: {r} {logs:?}"
    );
}
