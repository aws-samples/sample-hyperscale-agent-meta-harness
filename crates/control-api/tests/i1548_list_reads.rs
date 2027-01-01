//! Issue 1548: what one page of the run list and the detail of one run read of DynamoDB when one user has 250 active runs, and what the
//! service answers when the table refuses reads. The real `DynamoStore` runs over a stand-in of the table that answers each call by its key
//! and records it; nothing leaves the process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::infallible_client_fn;
use aws_smithy_types::body::SdkBody;
use chat_support::{ME, SONNET, World, agent_item, at, goal_item, message, request, run_item};
use control_api::aws::DynamoStore;
use control_api::handler::{Deps, Store, V1Response, handle_logged};
use control_api::lambda::serve;
use control_api::run_index::{Budgets, list_rows};
use control_api::version::{LabelParameters, LabelStore, ReleaseLabel};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

const RUNS: u64 = 250;
const REFUSED: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException","message":"The level of configured provisioned throughput for one or more partitions of the table was exceeded"}"#;
const CONFLICT: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException","message":"Transaction cancelled","CancellationReasons":[{"Code":"TransactionConflict"}]}"#;

fn rid(i: u64) -> String {
    format!("01K5{i:022}")
}

/// A JSON value as a DynamoDB attribute value.
fn av(v: &Value) -> Value {
    match v {
        Value::String(s) => json!({"S": s}),
        Value::Number(n) => json!({"N": n.to_string()}),
        Value::Bool(b) => json!({"BOOL": b}),
        Value::Null => json!({"NULL": true}),
        Value::Array(a) => json!({"L": a.iter().map(av).collect::<Vec<_>>()}),
        Value::Object(_) => json!({"M": attributes(v)}),
    }
}

fn attributes(v: &Value) -> Map<String, Value> {
    v.as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), av(v)))
        .collect()
}

fn stored(pk: &str, sk: &str, item: &impl serde::Serialize) -> Value {
    let mut m = attributes(&serde_json::to_value(item).unwrap());
    m.insert("PK".into(), json!({"S": pk}));
    m.insert("SK".into(), json!({"S": sk}));
    Value::Object(m)
}

/// The oldest run is in its second session; the sixth newest has not started its first yet.
fn sessions(i: u64) -> u64 {
    match i {
        1 => 2,
        245 => 0,
        _ => 1,
    }
}

fn run(i: u64) -> Value {
    let mut r = run_item(&rid(i), ME, "active", &at(i), json!({"mode": "s3-only"}));
    r.slice = (sessions(i) > 1).then_some(2);
    stored(&format!("RUN#{}", rid(i)), "META", &r)
}

fn indexed(i: u64) -> Value {
    let item = json!({"runId": rid(i), "createdAt": at(i), "promptHead": format!("Write file {i}"), "model": SONNET,
        "repository": "s3-only", "lastActivity": at(i), "runName": "Percent change with tests", "runNameSource": "ai",
        "runTags": ["topic:calc"]});
    let sk = ham_core::run_index::search_sk(&at(i), &rid(i));
    stored(&ham_core::run_index::owner_pk(ME), &sk, &item)
}

fn turn(i: u64, n: u64) -> Value {
    let item = json!({"runId": rid(i), "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": at(i), "rulesDigest": "",
        "version": 1, "liveUsage": {"inputTokens": i, "outputTokens": 1, "cacheReadInputTokens": 0, "cacheWriteInputTokens": 0}});
    stored(
        &format!("RUN#{}", rid(i)),
        &format!("TURN#direct#{n:06}"),
        &item,
    )
}

/// The number of the run a key names.
fn number(key: &str) -> u64 {
    let id = key.split('#').nth(1).unwrap();
    id[4..].parse().unwrap()
}

fn text(v: &Value) -> &str {
    v["S"].as_str().unwrap_or_default()
}

/// The calls the stand-in took: what each one read (`GSI1`, `SRCH`, `EVT`, `AGENT`, `TURN`, `META`, ...) and its body.
type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// What a call reads, by its operation and its key.
fn kind_of(op: &str, b: &Value) -> String {
    let values = &b["ExpressionAttributeValues"];
    let pk = text(&values[":pk"]);
    let sk = match op {
        "TransactGetItems" => return "TURNS".into(),
        "GetItem" => text(&b["Key"]["SK"]),
        _ if b["IndexName"] == "GSI1" => return "GSI1".into(),
        _ if pk.starts_with("EVT#") => pk,
        _ if pk.starts_with("OWNER#") => text(&values[":lo"]),
        _ => text(&values[":sk"]),
    };
    sk.split('#').next().unwrap().to_string()
}

/// The answer of a table that holds [`RUNS`] active runs of one user, each with one session and one event of this moment.
fn answer(kind: &str, b: &Value) -> Value {
    let values = &b["ExpressionAttributeValues"];
    let pk = text(&values[":pk"]);
    match kind {
        "GSI1" => {
            let next = b["ExclusiveStartKey"]
                .get("PK")
                .map_or(RUNS, |k| number(text(k)) - 1);
            let last = next.saturating_sub(99).max(1);
            let items: Vec<Value> = (last..=next).rev().map(run).collect();
            let mut page = json!({ "Items": items });
            if last > 1 {
                page["LastEvaluatedKey"] = json!({"PK": {"S": format!("RUN#{}", rid(last))}, "SK": {"S": "META"},
                    "ownerPrincipalArn": {"S": ME}, "createdAt": {"S": at(last)}});
            }
            page
        }
        "SRCH" if b.get("Key").is_some() => {
            let sk = text(&b["Key"]["SK"]);
            json!({"Item": indexed(sk.rsplit('#').next().unwrap()[4..].parse().unwrap())})
        }
        "SRCH" => {
            let (lo, hi) = (text(&values[":lo"]), text(&values[":hi"]));
            let items: Vec<Value> = (1..=RUNS)
                .map(indexed)
                .filter(|i| (lo..=hi).contains(&text(&i["SK"])))
                .collect();
            json!({ "Items": items })
        }
        "EVT" if pk.ends_with("#00") => json!({"Items": []}),
        "EVT" => {
            let n = number(pk);
            let (id, now) = (chat_support::ulid(n), control_api::ids::now_rfc3339());
            // The second oldest run waits for the user's answer.
            let e = match n {
                2 => chat_support::question(&rid(n), &id, &now),
                _ => message(&rid(n), &id, &now, "still going"),
            };
            json!({"Items": [stored(pk, &e.event_id, &json!({ "envelope": e }))]})
        }
        "AGENT" => {
            let a = agent_item(&rid(number(pk)), SONNET, "running");
            json!({"Items": [stored(pk, "AGENT#direct", &a)]})
        }
        "TURN" => {
            let i = number(pk);
            json!({"Items": (1..=sessions(i)).map(|n| turn(i, n)).collect::<Vec<_>>()})
        }
        "TURNS" => {
            let gets = b["TransactItems"].as_array().unwrap();
            assert!(
                (1..=100).contains(&gets.len()),
                "TransactGetItems takes 1 to 100 items"
            );
            let item = |g: &Value| {
                let key = &g["Get"]["Key"];
                let i = number(text(&key["PK"]));
                let n = text(&key["SK"])
                    .strip_prefix("TURN#direct#")
                    .unwrap()
                    .parse()
                    .unwrap();
                if n <= sessions(i) {
                    json!({"Item": turn(i, n)})
                } else {
                    json!({})
                }
            };
            json!({"Responses": gets.iter().map(item).collect::<Vec<_>>()})
        }
        "META" => json!({"Item": run(number(text(&b["Key"]["PK"])))}),
        "GOAL" => {
            let pk = text(&b["Key"]["PK"]);
            json!({"Item": stored(pk, "GOAL#root", &goal_item(&rid(number(pk)), "Write a file"))})
        }
        _ => json!({"Items": []}),
    }
}

/// The real store over the table; `refuse` answers the n-th call (from 1) of a kind itself.
fn table(
    refuse: impl Fn(&str, usize) -> Option<(u16, &'static str)> + Send + Sync + 'static,
) -> (DynamoStore, Calls) {
    let calls: Calls = Arc::default();
    let seen = calls.clone();
    let http = infallible_client_fn(move |r: http::Request<SdkBody>| {
        let op = r.headers()["x-amz-target"]
            .to_str()
            .unwrap()
            .rsplit('.')
            .next()
            .unwrap()
            .to_string();
        let b: Value = serde_json::from_slice(r.body().bytes().unwrap()).unwrap();
        let kind = kind_of(&op, &b);
        let n = {
            let mut seen = seen.lock().unwrap();
            seen.push((kind.clone(), b.clone()));
            seen.iter().filter(|(k, _)| *k == kind).count()
        };
        let (status, body) = match refuse(&kind, n) {
            Some((status, body)) => (status, body.to_string()),
            None => (200, answer(&kind, &b).to_string()),
        };
        http::Response::builder()
            .status(status)
            .header("content-type", "application/x-amz-json-1.0")
            .body(body)
            .unwrap()
    });
    let client = aws_sdk_dynamodb::Client::from_conf(
        aws_sdk_dynamodb::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_dynamodb::config::Region::new("us-west-2"))
            .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
            .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
            .http_client(http)
            .build(),
    );
    let store = DynamoStore {
        client,
        table: "hamh-live-harness".into(),
    };
    (store, calls)
}

/// `GET path` for the user over the [`table`].
async fn get(
    path: &str,
    query: &[(&str, &str)],
    refuse: impl Fn(&str, usize) -> Option<(u16, &'static str)> + Send + Sync + 'static,
) -> (V1Response, Value, Calls) {
    let (out, body, calls, _) = get_logged(path, query, refuse).await;
    (out, body, calls)
}

/// [`get`] and the lines the service logs.
async fn get_logged(
    path: &str,
    query: &[(&str, &str)],
    refuse: impl Fn(&str, usize) -> Option<(u16, &'static str)> + Send + Sync + 'static,
) -> (V1Response, Value, Calls, Vec<String>) {
    let (store, calls) = table(refuse);
    let w = World::new();
    let d = chat_support::deps(&w);
    let deps = Deps {
        store,
        blobs: d.blobs,
        execution: d.execution,
        account: d.account,
        operators: d.operators,
        controllers: d.controllers,
        repo_names: d.repo_names,
        default_model: d.default_model,
        default_engine: d.default_engine,
        opencode_default_model: d.opencode_default_model,
        workflow_files: d.workflow_files,
        test_authority: d.test_authority,
    };
    let (out, logs) = handle_logged(request(ME, "GET", path, query, ""), &deps).await;
    let body = serde_json::from_str(&out.body).unwrap();
    (out, body, calls, logs)
}

fn count(calls: &Calls, kind: &str) -> usize {
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k == kind)
        .count()
}

/// The calls by kind, as `<kind> <n>`.
fn counted(calls: &Calls) -> Vec<String> {
    let mut kinds: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|(k, _)| k.clone())
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
        .iter()
        .map(|k| format!("{k} {}", count(calls, k)))
        .collect()
}

#[tokio::test]
async fn i1548_a_page_of_active_runs_reads_one_tail_a_run_and_everything_else_once() {
    let (out, v, calls) = get("/v1/runs", &[], |_, _| None).await;
    assert_eq!(out.status, 200, "{v}");
    let rows = v["runs"].as_array().unwrap();
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0]["usage"]["inputTokens"], RUNS, "{}", rows[0]);
    assert!(
        rows[5].get("usage").is_none(),
        "no session yet: {}",
        rows[5]
    );
    assert_eq!(rows[99]["usage"]["inputTokens"], RUNS - 99, "{}", rows[99]);
    assert!(
        rows.iter()
            .all(|r| r["progress"].is_object() && r["name"].is_string())
    );
    assert_eq!(
        counted(&calls),
        ["EVT 100", "GSI1 1", "SRCH 1", "TURNS 1"],
        "{} reads",
        calls.lock().unwrap().len()
    );
    for (kind, b) in calls.lock().unwrap().iter() {
        assert_ne!(
            b["ConsistentRead"], true,
            "a page may be a second old: {kind}"
        );
    }
}

#[tokio::test]
async fn i1548_the_detail_of_one_run_holds_its_row_for_one_read_more() {
    let (out, v, calls) = get(&format!("/v1/runs/{}", rid(1)), &[], |_, _| None).await;
    assert_eq!(out.status, 200, "{v}");
    let (_, list, listed) = get("/v1/runs", &[("q", &rid(1)), ("since", &at(1))], |_, _| {
        None
    })
    .await;
    println!("the list read of the same row: {:?}", counted(&listed));
    for m in ["name", "nameSource", "tags"] {
        assert!(!v["row"][m].is_null(), "{m}: {v}");
        assert_eq!(v["row"][m], list["runs"][0][m], "{m}");
    }
    assert!(
        v["row"].get("runId").is_none(),
        "what the summary holds is not sent twice: {v}"
    );
    assert_eq!(
        list["runs"][0]["usage"]["inputTokens"], 2,
        "both sessions: {list}"
    );
    // The newest event of the run, not the creation time its search item holds.
    assert!(
        v["row"]["lastActivity"].as_str().unwrap() > at(1).as_str(),
        "{v}"
    );
    assert_eq!(
        counted(&calls),
        [
            "AGENT 1",
            "EVT 1",
            "GOAL 1",
            "META 1",
            "RISKDEC 1",
            "SRCH 1",
            "TURN 1"
        ]
    );
    // After the user's own start or cancel this answer is fresh: every read of it is strongly consistent.
    for (kind, b) in calls.lock().unwrap().iter() {
        assert_eq!(b["ConsistentRead"], true, "{kind}");
    }
}

#[tokio::test]
async fn i1548_a_row_with_a_question_is_read_as_a_page_is() {
    let (_, v, calls) = get("/v1/runs", &[("q", &rid(2)), ("since", &at(2))], |_, _| {
        None
    })
    .await;
    assert!(v["runs"][0]["needsInput"].is_object(), "{v}");
    assert_eq!(
        count(&calls, "EVT"),
        2,
        "the agent's tail and the service's"
    );
    for (kind, b) in calls.lock().unwrap().iter() {
        assert_ne!(
            b["ConsistentRead"], true,
            "a page may be a second old: {kind} {b}"
        );
    }
}

#[tokio::test]
async fn i1548_a_search_item_that_cannot_be_read_leaves_the_name_out() {
    let refuse = |k: &str, _| (k == "SRCH").then_some((400, REFUSED));
    let (out, v, _) = get(&format!("/v1/runs/{}", rid(1)), &[], refuse).await;
    assert_eq!(out.status, 200, "{v}");
    assert!(v["row"].is_object(), "the client reads no list for it: {v}");
    assert!(v["row"].get("name").is_none(), "{v}");
}

#[tokio::test]
async fn i1548_a_refused_read_of_a_page_ends_it_with_a_wait() {
    for (kind, most) in [
        ("GSI1", 1),
        ("SRCH", 2),
        ("EVT", 11),
        ("TURNS", 103),
        ("MSG", 103 + 8 * 2),
    ] {
        let refuse = move |k: &str, _| (k == kind).then_some((400, REFUSED));
        let (out, v, calls) = get("/v1/runs", &[("messages", "1")], refuse).await;
        assert_eq!(out.status, 503, "{kind}: {:?}", counted(&calls));
        assert_eq!(v["code"], "unavailable", "{kind}: {v}");
        assert_eq!(out.retry_after_s, Some(5), "{kind}");
        let n = calls.lock().unwrap().len();
        assert!(n <= most, "{kind}: the page went on: {n} reads");
    }
}

/// The list of a controller of the stage joins one partition for each owner: the first refusal ends it too.
#[tokio::test]
async fn i1548_a_refused_read_ends_the_list_of_every_owner() {
    let w = World::new();
    let account = harness_protocol::target::E2E_ACCOUNT;
    *w.controllers.lock().unwrap() = vec![format!("arn:aws:iam::{account}:role/neutral")];
    for i in 1..=5 {
        let owner = format!("arn:aws:sts::{account}:assumed-role/Admin/person-{i}");
        w.add_run(run_item(
            &rid(i),
            &owner,
            "complete",
            &at(i),
            json!({"mode": "s3-only"}),
        ));
    }
    w.index_read_refused
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let caller = format!("arn:aws:sts::{account}:assumed-role/neutral/runner");
    let deps = chat_support::deps(&w);
    let (out, _) = handle_logged(request(&caller, "GET", "/v1/runs", &[], ""), &deps).await;
    assert_eq!(out.status, 503, "{}", out.body);
    assert_eq!(
        w.count("run_index_between"),
        1,
        "no further read of a table that refuses them"
    );
}

#[tokio::test]
async fn i1548_a_write_of_a_turn_at_the_same_moment_costs_one_more_read() {
    let refuse = |k: &str, n| (k == "TURNS" && n == 1).then_some((400, CONFLICT));
    let (out, v, calls) = get("/v1/runs", &[], refuse).await;
    assert_eq!(out.status, 200, "{v}");
    assert_eq!(v["runs"][0]["usage"]["inputTokens"], RUNS, "{v}");
    assert_eq!(count(&calls, "TURNS"), 2);
}

#[tokio::test]
async fn i1548_more_than_a_hundred_turn_items_are_read_a_hundred_at_a_time() {
    let (store, calls) = table(|_, _| None);
    let runs: Vec<(String, u32)> = (1..=150).map(|i| (rid(i), 2)).collect();
    let (turns, _) = store.turns_of(&runs).await.unwrap();
    // The oldest run is in its second session; the second session of every other run has no item.
    let read: Vec<(String, u32)> = turns.into_iter().map(|t| (t.run_id, t.n)).collect();
    let mut there = vec![(rid(1), 1), (rid(1), 2)];
    there.extend((2..=150).map(|i| (rid(i), 1)));
    assert_eq!(read, there);
    assert_eq!(counted(&calls), ["TURNS 3"]);
}

#[tokio::test]
async fn i1548_a_turn_item_that_does_not_parse_is_logged() {
    let mut bad = turn(RUNS - 1, 1);
    bad["n"] = json!({"S": "one"});
    let items = json!({"Responses": [{"Item": turn(RUNS, 1)}, {"Item": bad}]}).to_string();
    let items: &'static str = items.leak();
    let answer = move |k: &str, _| (k == "TURNS").then_some((200, items));
    let (out, v, _, logs) = get_logged("/v1/runs", &[], answer).await;
    assert_eq!(out.status, 200, "{v}");
    assert_eq!(v["runs"][0]["usage"]["inputTokens"], RUNS, "{v}");
    let of_it: Vec<_> = logs.iter().filter(|l| l.contains(&rid(RUNS - 1))).collect();
    assert_eq!(of_it.len(), 1, "one line names the run: {logs:?}");
}

#[tokio::test]
async fn i1548_a_late_read_of_the_turn_items_leaves_the_messages_of_the_rows() {
    let w = World::new();
    let id = rid(1);
    w.add_run(run_item(
        &id,
        ME,
        "active",
        &at(1),
        json!({"mode": "s3-only"}),
    ));
    let page = json!({"runId": id, "admission": "open", "epoch": "sess-1", "epochNo": 1, "watermark": 1, "messages": [
        {"messageId": "01M5A2R7K3C9XJ4D8E01000001", "seq": 1, "mode": "next", "state": "pending", "text": "Go on",
         "epochNo": 1, "acceptedAt": at(1), "updatedAt": at(1), "history": []}]});
    let page = serde_json::from_value(page).unwrap();
    w.message_pages.lock().unwrap().insert(id.clone(), page);
    *w.usage_slow_for.lock().unwrap() = Some(id);
    let budgets = Budgets {
        total: std::time::Duration::from_secs(1),
        ..Budgets::DEFAULT
    };
    let req = request(ME, "GET", "/v1/runs", &[("messages", "1")], "");
    let (out, logs) = list_rows(&req, ME, &chat_support::deps(&w), budgets).await;
    assert_eq!(out.status, 200, "{}", out.body);
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let row = &v["runs"][0];
    assert!(row.get("usage").is_none(), "{row}");
    assert!(
        row["messages"].is_object(),
        "a late read of the Turn items took the messages: {row} {logs:?}"
    );
}

#[tokio::test]
async fn i1548_an_ended_run_without_a_search_item_has_an_empty_row() {
    let w = World::new();
    let id = rid(1);
    w.add_run(run_item(
        &id,
        ME,
        "complete",
        &at(1),
        json!({"mode": "s3-only"}),
    ));
    let (status, v, _) = chat_support::get_logged(&w, ME, &format!("/v1/runs/{id}"), &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["row"], json!({}), "the client reads no list for it: {v}");
}

#[tokio::test(start_paused = true)]
async fn i1548_a_read_that_does_not_end_is_answered_within_fifteen_seconds() {
    let w = World::new();
    let id = rid(1);
    w.add_run(run_item(
        &id,
        ME,
        "active",
        &at(1),
        json!({"mode": "s3-only"}),
    ));
    *w.usage_slow_for.lock().unwrap() = Some(id.clone());
    let path = format!("/v1/runs/{id}");
    let event = json!({
        "resource": path, "path": path, "httpMethod": "GET", "headers": {}, "multiValueHeaders": {},
        "queryStringParameters": null, "multiValueQueryStringParameters": null, "pathParameters": null,
        "stageVariables": null, "isBase64Encoded": false, "body": null,
        "requestContext": {"accountId": "111122223333", "resourceId": "abc", "stage": "live", "requestId": "req-1",
            "resourcePath": path, "httpMethod": "GET", "apiId": "api123", "path": format!("/live{path}"),
            "identity": {"userArn": ME, "sourceIp": "203.0.113.9"}}
    });
    let event = lambda_http::request::from_str(&event.to_string()).unwrap();
    let began = tokio::time::Instant::now();
    let out = serve(&event, &chat_support::deps(&w), &ReleaseLabel::new(NoLabel))
        .await
        .unwrap();
    assert_eq!(
        out.status(),
        503,
        "the answer came after {:?}",
        began.elapsed()
    );
    assert_eq!(out.headers()["retry-after"], "5");
    assert!(began.elapsed().as_secs() < 15, "{:?}", began.elapsed());
}

/// A GET ends within the limit above by itself where it can answer in part: the count of the risk decisions reads each run's.
#[tokio::test(start_paused = true)]
async fn i1548_a_count_over_many_runs_answers_in_part_before_the_limit() {
    let w = World::new();
    for i in 1..=300 {
        w.add_run(run_item(
            &rid(i),
            ME,
            "complete",
            &at(i),
            json!({"mode": "s3-only"}),
        ));
    }
    *w.risk_sleep.lock().unwrap() = std::time::Duration::from_millis(100);
    let began = tokio::time::Instant::now();
    let (out, _) = handle_logged(
        request(ME, "GET", "/v1/risk/calibration", &[], ""),
        &chat_support::deps(&w),
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.body);
    assert!(began.elapsed().as_secs() < 14, "{:?}", began.elapsed());
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!(v["partial"], true, "{v}");
}

/// A stage without a release label.
struct NoLabel;

impl LabelStore for NoLabel {
    async fn read(&self) -> Result<LabelParameters, String> {
        Ok(LabelParameters::default())
    }
}
