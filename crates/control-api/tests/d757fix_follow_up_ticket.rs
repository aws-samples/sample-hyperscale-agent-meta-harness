//! Issue 757, the review of its first run: a follow-up started by run id (`continueFrom` without `externalRef`: `ham continue <runId>` and the
//! terminal app's follow-up) carries the ticket of the run it continues. control-api reads that run for every follow-up already (it resolves
//! the delivered head there), so the start takes the source run's `externalRef` from it: the Run item, the stored request and the search item
//! of the follow-up name the ticket, and `q` finds the follow-up among the ticket's runs. A follow-up that names a ticket keeps its own, and a
//! follow-up of a run without a ticket has none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, get, request, run_item};
use harness_protocol::store::s3;
use serde_json::{Value, json};

const SOURCE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";

fn ticket() -> Value {
    json!({"kind": "jira", "key": "PROJ-123", "url": "https://tracker.example.com/browse/PROJ-123"})
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

/// A finished run of `ME` that delivered `HEAD`, with `ticket` on its Run item.
fn world_with_source(ticket: Option<Value>) -> World {
    let w = World::new();
    let mut run = serde_json::to_value(run_item(
        SOURCE,
        ME,
        "complete",
        "2026-10-15T13:00:00Z",
        json!({"mode": "s3-only"}),
    ))
    .unwrap();
    if let Some(t) = ticket {
        run["externalRef"] = t;
    }
    w.add_run(serde_json::from_value(run).unwrap());
    w.put_object(&s3::verified_bundle_key(SOURCE), bundle(HEAD, SOURCE));
    w
}

fn follow_up(named: Option<Value>) -> Value {
    let mut b = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": SONNET,
                       "continueFrom": {"runId": SOURCE}});
    if let Some(t) = named {
        b["externalRef"] = t;
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> String {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!(out.status, 201, "{v}");
    v["runId"].as_str().unwrap().to_string()
}

fn stored_request(w: &World, run: &str) -> Value {
    let objects = w.objects.lock().unwrap();
    serde_json::from_slice(
        objects
            .get(&s3::request_key(run))
            .unwrap_or_else(|| panic!("no stored request of {run}")),
    )
    .unwrap()
}

fn item_json(w: &World, run: &str) -> Value {
    let items = w.indexed(ME);
    serde_json::to_value(
        items
            .iter()
            .find(|i| i.run_id == run)
            .unwrap_or_else(|| panic!("no search item of {run}: {items:?}")),
    )
    .unwrap()
}

#[tokio::test]
async fn d757fix_a_follow_up_by_run_id_carries_the_ticket_of_the_run_it_continues() {
    let w = world_with_source(Some(ticket()));
    let id = start(&w, "k-follow", &follow_up(None)).await;
    let (status, detail) = get(&w, ME, &format!("/v1/runs/{id}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(
        detail["summary"]["externalRef"],
        ticket(),
        "the follow-up names the ticket of the run it continues: {detail}"
    );
    assert_eq!(stored_request(&w, &id)["externalRef"], ticket());
    assert_eq!(item_json(&w, &id)["externalRef"], ticket());
    // The ticket's runs, through the index: the follow-up is among them.
    let (status, list) = get(&w, ME, "/v1/runs", &[("q", "jira:PROJ-123")]).await;
    assert_eq!(status, 200, "{list}");
    assert!(
        list["runs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["runId"] == id.as_str() && r["externalRef"] == ticket()),
        "{list}"
    );
}

#[tokio::test]
async fn d757fix_a_follow_up_that_names_a_ticket_keeps_its_own() {
    let w = world_with_source(Some(ticket()));
    let own = json!({"kind": "linear", "key": "ENG-9"});
    let id = start(&w, "k-own", &follow_up(Some(own.clone()))).await;
    let (_, detail) = get(&w, ME, &format!("/v1/runs/{id}"), &[]).await;
    assert_eq!(detail["summary"]["externalRef"], own, "{detail}");
    assert_eq!(item_json(&w, &id)["externalRef"], own);
}

#[tokio::test]
async fn d757fix_guard_a_follow_up_of_a_run_without_a_ticket_has_none() {
    let w = world_with_source(None);
    let id = start(&w, "k-bare", &follow_up(None)).await;
    let (_, detail) = get(&w, ME, &format!("/v1/runs/{id}"), &[]).await;
    assert!(detail["summary"].get("externalRef").is_none(), "{detail}");
    assert!(stored_request(&w, &id).get("externalRef").is_none());
    assert!(item_json(&w, &id).get("externalRef").is_none());
}
