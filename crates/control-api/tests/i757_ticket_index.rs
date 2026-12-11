//! Issue 757: the ticket key of a run (`externalRef`: the tracker, the key, an optional address) in the run index. A start that names a
//! ticket keeps it on the Run item and writes it once into the run's search item; every row of the run list names it, and `q` finds the
//! runs of a key through the index, a failed, a zip-only and a cancelled run among them, each with its base commit and its stop. A run
//! without a key has no member, and a start without one stores what it stored before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, SONNET, World, at, deps, get, goal_item, post, request, run_item};
use ham_core::run_index::RunIndexItem;
use serde_json::{Value, json};

const BASE: &str = "0123456789abcdef0123456789abcdef01234567";

fn ticket() -> Value {
    json!({"kind": "jira", "key": "PROJ-123", "url": "https://tracker.example.com/browse/PROJ-123"})
}

fn start_body(prompt: &str, ticket: Option<Value>) -> String {
    let mut b = json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": SONNET});
    if let Some(t) = ticket {
        b["externalRef"] = t;
    }
    b.to_string()
}

async fn start(w: &World, key: &str, body: &str) -> (u16, Value) {
    let mut req = request(ME, "POST", "/v1/direct/runs", &[], body);
    req.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(req, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// The search item as JSON: what the store holds, member by member.
fn item_json(w: &World, run: &str) -> Value {
    let items = w.indexed(ME);
    let item = items
        .iter()
        .find(|i| i.run_id == run)
        .unwrap_or_else(|| panic!("no search item of {run}: {items:?}"));
    serde_json::to_value(item).unwrap()
}

fn row<'a>(body: &'a Value, run: &str) -> &'a Value {
    body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run)
        .unwrap_or_else(|| panic!("no row of {run}: {body}"))
}

fn ids(body: &Value) -> Vec<String> {
    body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn i757_a_start_with_a_ticket_key_writes_it_to_the_search_item_once() {
    let w = World::new();
    let body = start_body("Fix the login form", Some(ticket()));
    let (status, v) = start(&w, "k-757", &body).await;
    assert_eq!(status, 201, "the start with a ticket key is served: {v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert_eq!(item_json(&w, &run)["externalRef"], ticket());
    assert_eq!(w.count("put_run_index"), 1, "one write of the search item");
    // The Run item keeps the request's member, so the run's own read names the ticket.
    let (status, detail) = get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["summary"]["externalRef"], ticket());
    // A repeat of the start with the same Idempotency-Key is the same run and leaves one item with the same key.
    let (status, again) = start(&w, "k-757", &body).await;
    assert!(status == 200 || status == 201, "{status} {again}");
    assert_eq!(again["runId"], run.as_str());
    assert_eq!(w.indexed(ME).len(), 1);
    assert_eq!(item_json(&w, &run)["externalRef"], ticket());
}

#[tokio::test]
async fn i757_list_rows_carry_the_ticket_key_and_a_run_without_one_has_no_member() {
    let w = World::new();
    let (_, with) = start(&w, "k-1", &start_body("Fix the login form", Some(ticket()))).await;
    let (_, without) = start(&w, "k-2", &start_body("Tidy the readme", None)).await;
    let (status, body) = get(&w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        row(&body, with["runId"].as_str().unwrap())["externalRef"],
        ticket()
    );
    let bare = row(&body, without["runId"].as_str().unwrap());
    assert!(
        bare.get("externalRef").is_none(),
        "a run without a ticket key has no member: {bare}"
    );
    let item = item_json(&w, without["runId"].as_str().unwrap());
    assert!(item.get("externalRef").is_none(), "{item}");
}

/// Run `i` of the fixture: its Run item (with `key` when `on_run`), its goal and its search item (with `key`, and the base commit).
fn seed(w: &World, i: u64, status: &str, key: Option<&str>, on_run: bool) -> String {
    let id = format!("01K7{i:022}");
    let mut run = serde_json::to_value(run_item(
        &id,
        ME,
        status,
        &at(i),
        json!({"mode": "s3-only"}),
    ))
    .unwrap();
    let reference = key.map(|k| json!({"kind": "jira", "key": k}));
    if let (Some(r), true) = (&reference, on_run) {
        run["externalRef"] = r.clone();
    }
    if status == "blocked" {
        run["statusReason"] = json!("blocked: the tests did not pass");
    }
    w.add_run(serde_json::from_value(run).unwrap());
    w.goals
        .lock()
        .unwrap()
        .insert(id.clone(), goal_item(&id, &format!("Work number {i}")));
    let mut item = json!({
        "runId": id, "createdAt": at(i), "promptHead": format!("Work number {i}"), "promptTruncated": false,
        "model": SONNET, "repository": "s3-only", "lastActivity": at(i), "baseSha": BASE
    });
    if let Some(r) = reference {
        item["externalRef"] = r;
    }
    if status == "complete" {
        item["outcome"] = json!("the engine reported done");
        item["outcomeCode"] = json!("reported_done");
    }
    w.add_index(ME, serde_json::from_value::<RunIndexItem>(item).unwrap());
    id
}

#[tokio::test]
async fn i757_q_finds_the_runs_of_a_key_failed_zip_only_and_cancelled_among_them() {
    let w = World::new();
    let failed = seed(&w, 1, "blocked", Some("PROJ-123"), true);
    let zip_only = seed(&w, 2, "complete", Some("PROJ-123"), true);
    let cancelled = seed(&w, 3, "cleared", Some("PROJ-123"), true);
    // A run whose Run item predates the member: its search item alone holds the key.
    let index_only = seed(&w, 4, "complete", Some("PROJ-123"), false);
    let other_key = seed(&w, 5, "complete", Some("PROJ-9"), true);
    let no_key = seed(&w, 6, "complete", None, false);
    let (status, body) = get(&w, ME, "/v1/runs", &[("q", "PROJ-123")]).await;
    assert_eq!(status, 200, "{body}");
    let got = ids(&body);
    for run in [&failed, &zip_only, &cancelled, &index_only] {
        assert!(got.contains(run), "{run} is a run of the key: {got:?}");
    }
    for run in [&other_key, &no_key] {
        assert!(!got.contains(run), "{run} is not: {got:?}");
    }
    // The kind and the key together find the same runs.
    let (_, kinded) = get(&w, ME, "/v1/runs", &[("q", "jira:PROJ-123")]).await;
    assert_eq!(ids(&kinded), got);
    // Each row names the ticket, its base commit and its stop.
    for run in [&failed, &zip_only, &cancelled, &index_only] {
        let r = row(&body, run);
        assert_eq!(r["externalRef"]["key"], "PROJ-123", "{r}");
        assert_eq!(r["baseSha"], BASE, "{r}");
    }
    assert_eq!(row(&body, &failed)["status"], "blocked");
    assert_eq!(
        row(&body, &failed)["statusReason"],
        "blocked: the tests did not pass"
    );
    assert_eq!(row(&body, &zip_only)["outcomeCode"], "reported_done");
    assert_eq!(row(&body, &zip_only)["target"], json!({"mode": "s3-only"}));
    assert_eq!(row(&body, &cancelled)["status"], "cleared");
    // Another principal finds nothing of them.
    let (_, theirs) = get(&w, OTHER, "/v1/runs", &[("q", "PROJ-123")]).await;
    assert!(ids(&theirs).is_empty(), "{theirs}");
}

#[tokio::test]
async fn i757_the_backfill_writes_the_ticket_key_of_the_run_item() {
    let w = World::new();
    let id = "01K70000000000000000000042".to_string();
    let mut run = serde_json::to_value(run_item(
        &id,
        ME,
        "complete",
        &at(42),
        json!({"mode": "s3-only"}),
    ))
    .unwrap();
    run["externalRef"] = ticket();
    w.add_run(serde_json::from_value(run).unwrap());
    w.goals
        .lock()
        .unwrap()
        .insert(id.clone(), goal_item(&id, "Fix the login form"));
    let (status, report, _) = post(&w, ME, "/v1/runs/index", &[], "{}").await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(item_json(&w, &id)["externalRef"], ticket());
}

#[tokio::test]
async fn i757_guard_a_start_without_a_key_writes_the_item_it_wrote_before() {
    let w = World::new();
    let (status, v) = start(&w, "k-plain", &start_body("Tidy the readme", None)).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap();
    let item = item_json(&w, run);
    let mut keys: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "createdAt",
            "lastActivity",
            "model",
            "promptHead",
            "promptTruncated",
            "repository",
            "runId"
        ],
        "{item}"
    );
}
