//! Issue 646 item 4: the owner's side of the nine weak rows of the ownership walk (`b633_every_run_scoped_route_refuses_a_caller_who_does_not_own_the_run`
//! in `tests/handler.rs`). On the walk's double those rows answered the owner 503, because the double kept no message ledger, tag state,
//! search table or snapshot record and could not record a cancel, so nothing showed that the stranger was refused data that was really
//! there. Here the same double with its opt-in stores (`Fake::with_stores`) holds the row's data; the stranger asks first and is refused
//! as the walk refuses, sees none of that data and changes no store; then the owner's answer on the same request names the stored data.
//! On the double without the stores the same owner requests answer 503, so it is the stores that changed the answer.
#![allow(clippy::unwrap_used)]

use crate::handler::{
    Fake, ME, OTHER, PROMPT, WalkRow, deps, started_run, walk_rows, walk_send, walk_word,
};
use control_api::handler::RunUsage;
use ham_core::run_index::{RunIndexItem, owner_pk, search_sk};
use ham_core::runsearch::SearchItem;
use ham_core::snapshot::SNAPSHOT_REF;
use harness_protocol::direct::s3;
use harness_protocol::messages::SendMessageRequest;
use harness_protocol::store::AgentItem;
use message_ledger::Ledger;
use serde_json::{Value, json};

/// The artifact and message ids of the walk's rows.
const ART: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X42";
const MSG: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
/// The text the walk's message row sends.
const MSG_TEXT: &str = "please also add docs";
/// A message of the owner the ledger holds before anybody asks.
const SEEDED: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT2A";
const SEEDED_TEXT: &str = "rename the helper to pct_change and keep the old name";
/// A tag of the owner the run's index item holds before anybody asks.
const SEEDED_TAG: &str = "topic:owner-only";
/// The tag the walk's edit row adds.
const WALK_TAG: &str = "topic:walk";
/// The commits of the seeded snapshot (the bytes of `tests/snapshot.rs`).
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";

/// The nine rows, by the walk's labels.
const SNAPSHOT: &str = "POST /v1/runs/{id}/snapshot/download-url";
const CANCEL: &str = "POST /v1/runs/{id}/cancel";
const DISCARD: &str = "POST /v1/runs/{id}/cancel?discard=true";
const SEND: &str = "POST /v1/runs/{id}/messages";
const LIST: &str = "GET /v1/runs/{id}/messages";
const GET_ONE: &str = "GET /v1/runs/{id}/messages/{message}";
const WITHDRAW: &str = "POST /v1/runs/{id}/messages/{message}/withdraw";
const TAGS: &str = "POST /v1/tags/edit";
const SEARCH: &str = "GET /v1/search";
const NINE: [&str; 9] = [
    SNAPSHOT, CANCEL, DISCARD, SEND, LIST, GET_ONE, WITHDRAW, TAGS, SEARCH,
];

/// The walk's row `label` for run `id`, its message rows naming message `msg`.
fn row(id: &str, msg: &str, label: &str) -> WalkRow {
    walk_rows(id, ART, msg)
        .into_iter()
        .find(|r| r.label == label)
        .unwrap_or_else(|| panic!("the walk has no row {label}"))
}

fn body_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// What the walk asks of the stranger on a run route: the answer a run that does not exist gets.
fn assert_not_found(label: &str, status: u16, body: &str) {
    let v = body_of(body);
    assert!(
        status == 404 && v["code"] == "not-found",
        "OTHER was not refused on {label}: {}: {body}",
        walk_word(status, body)
    );
}

fn assert_no_leak(label: &str, body: &str, seeded: &[&str]) {
    let leaked: Vec<&str> = seeded
        .iter()
        .copied()
        .filter(|s| body.contains(s))
        .collect();
    assert!(
        leaked.is_empty(),
        "OTHER body leaks {leaked:?} on {label}: {body}"
    );
}

/// The run's Agent item: a live direct session that registered both message controls, as `tests/messages.rs` seeds it.
fn seed_agent(f: &Fake, id: &str) {
    let agent: AgentItem = serde_json::from_value(json!({
        "runId": id, "agentId": "direct", "taskId": "root", "attempt": 1, "runtimeArn": "arn:aws:bedrock-agentcore:x",
        "runtimeSessionId": "s", "generation": 1, "engine": "cline", "engineVersion": "1", "transport": "acp",
        "modelId": "global.anthropic.claude-sonnet-5-5", "pool": "p", "status": "running",
        "harnessControls": ["message.next", "message.now"], "version": 1}))
    .unwrap();
    f.usage.lock().unwrap().insert(
        id.to_string(),
        RunUsage {
            agents: vec![agent],
            turns: vec![],
            answered: Default::default(),
        },
    );
}

/// The bytes of `bundle` and `record` of `tests/snapshot.rs`: a copy that holds the whole history, and its record.
fn bundle(head: &str, filler: usize) -> Vec<u8> {
    let mut b = format!("# v2 git bundle\n{head} {SNAPSHOT_REF}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, filler));
    b
}

fn record(head: &str) -> Vec<u8> {
    json!({"schemaVersion": 1, "headSha": head, "baseSha": BASE, "at": "2026-10-15T13:10:00Z", "count": 3})
        .to_string()
        .into_bytes()
}

/// The snapshot of session 1 of the run: its bundle and its record. Returns the bundle's key.
fn seed_snapshot(f: &Fake, id: &str) -> String {
    let key = s3::snapshot_bundle_key_t(id, 1);
    let mut blobs = f.blobs.lock().unwrap();
    blobs.insert(key.clone(), bundle(HEAD, 4096));
    blobs.insert(s3::snapshot_json_key_t(id, 1), record(HEAD));
    key
}

fn created_at(f: &Fake, id: &str) -> String {
    f.runs.lock().unwrap()[id].created_at.clone()
}

/// One message of the owner, admitted by the real ledger. A double without the stores has no ledger to hold it.
async fn seed_message(f: &Fake, id: &str) {
    let Some(s) = &f.stores else { return };
    let req: SendMessageRequest =
        serde_json::from_value(json!({"messageId": SEEDED, "text": SEEDED_TEXT})).unwrap();
    Ledger::with_clock(s.table.clone(), s.clock.clone())
        .admit(id, ME, &req)
        .await
        .unwrap();
}

/// The run's index item under the owner's partition, holding one tag of the owner. A double without the stores has no index.
fn seed_tag(f: &Fake, id: &str) {
    let Some(s) = &f.stores else { return };
    let created = created_at(f, id);
    s.index.lock().unwrap().insert(
        (ME.to_string(), search_sk(&created, id)),
        RunIndexItem {
            run_id: id.to_string(),
            created_at: created,
            prompt_head: PROMPT.to_string(),
            repository: "cc:hamh-e2e-python-calc".to_string(),
            run_tags_user: Some(vec![SEEDED_TAG.to_string()]),
            run_tags_rev: Some(1),
            ..RunIndexItem::default()
        },
    );
}

/// The run's search item under the owner's partition, as `tests/search_route.rs` builds one for a run without a body. A double without
/// the stores has no search table.
fn seed_search(f: &Fake, id: &str) {
    let Some(s) = &f.stores else { return };
    let created = created_at(f, id);
    s.search.lock().unwrap().insert(
        owner_pk(ME),
        vec![SearchItem {
            sk: search_sk(&created, id),
            run_id: id.to_string(),
            created_at: created,
            prompt_head: Some(PROMPT.into()),
            repository: Some("cc:hamh-e2e-python-calc".into()),
            model: Some("Claude Sonnet 5.5".into()),
            ..SearchItem::default()
        }],
    );
}

/// What a stranger's request must leave as it was: the run, goal and event maps, the queued controls, the presigns and the blobs, and
/// with the stores the ledger's table, the index, the search table and the stops.
fn stored(f: &Fake) -> String {
    let mut out = format!(
        "runs={:?}\ngoals={:?}\nevents={:?}\ncontrols={:?}\npresigned={:?}\nblobs={:?}\n",
        f.runs.lock().unwrap(),
        f.goals.lock().unwrap(),
        f.events.lock().unwrap(),
        f.controls.lock().unwrap(),
        f.presigned.lock().unwrap(),
        f.blobs.lock().unwrap(),
    );
    if let Some(s) = &f.stores {
        out.push_str(&format!(
            "ledger={:?}\nindex={:?}\nsearch={:?}\nstops={:?}\n",
            s.table.all(),
            s.index.lock().unwrap(),
            s.search.lock().unwrap(),
            s.stops.lock().unwrap(),
        ));
    }
    out
}

// ---- (a) the snapshot record -----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i646_the_owner_downloads_the_stored_snapshot_and_a_stranger_is_refused_it() {
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-snap").await;
    let key = seed_snapshot(&f, &id);
    let d = deps(&f);
    let r = row(&id, MSG, SNAPSHOT);

    let before = stored(&f);
    let (os, ob) = walk_send(&d, OTHER, &r).await;
    assert_not_found(SNAPSHOT, os, &ob);
    assert_no_leak(
        SNAPSHOT,
        &ob,
        &[PROMPT, ME, &key, HEAD, BASE, "snapshot.bundle"],
    );
    assert_eq!(stored(&f), before, "the stranger's request changed a store");

    let (ms, mb) = walk_send(&d, ME, &r).await;
    assert_eq!(ms, 200, "the owner's snapshot download: {mb}");
    let v = body_of(&mb);
    assert!(
        v["url"].as_str().is_some_and(|u| u.contains(&key)),
        "the URL names the bundle: {v}"
    );
    assert_eq!(
        (v["headSha"].clone(), v["baseSha"].clone()),
        (json!(HEAD), json!(BASE)),
        "the answer names the record's commits: {v}"
    );
    let presigned = f.presigned.lock().unwrap();
    assert_eq!(presigned.len(), 1, "exactly one presign: {presigned:?}");
    assert_eq!(presigned[0].0, key);
}

// ---- (b) the run writes of a cancel ----------------------------------------------------------------------------------------------

#[tokio::test]
async fn i646_the_owners_cancel_is_recorded_on_the_stored_run_and_a_strangers_changes_nothing() {
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-cancel").await;
    seed_agent(&f, &id);
    let d = deps(&f);
    let r = row(&id, MSG, CANCEL);

    let before = stored(&f);
    let (os, ob) = walk_send(&d, OTHER, &r).await;
    assert_not_found(CANCEL, os, &ob);
    assert_no_leak(CANCEL, &ob, &[PROMPT, ME, "requestedAt"]);
    assert_eq!(stored(&f), before, "the stranger's cancel changed a store");

    let (ms, mb) = walk_send(&d, ME, &r).await;
    assert_eq!(ms, 200, "the owner's keep-the-work cancel: {mb}");
    let v = body_of(&mb);
    assert_eq!(
        (v["runId"].clone(), v["status"].clone()),
        (json!(id), json!("active")),
        "{v}"
    );
    let at = v["cancel"]["requestedAt"]
        .as_str()
        .unwrap_or_else(|| panic!("the answer carries its cancel record: {v}"))
        .to_string();
    let run = f.runs.lock().unwrap()[&id].clone();
    assert_eq!(
        run.cancel_requested_at.as_deref(),
        Some(at.as_str()),
        "the run item holds cancelRequestedAt"
    );
    // The keep-the-work cancel asks the live session to stop and stops no execution.
    assert_eq!(
        f.controls.lock().unwrap().len(),
        1,
        "one Cancel control queued"
    );
    assert!(f.stores.as_ref().unwrap().stops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i646_the_owners_discard_clears_the_stored_run_and_a_strangers_changes_nothing() {
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-discard").await;
    seed_agent(&f, &id);
    let d = deps(&f);
    let r = row(&id, MSG, DISCARD);
    let run_version = f.runs.lock().unwrap()[&id].version;
    let goal_version = f.goals.lock().unwrap()[&id].version;
    let events = f.events.lock().unwrap().len();

    let before = stored(&f);
    let (os, ob) = walk_send(&d, OTHER, &r).await;
    assert_not_found(DISCARD, os, &ob);
    assert_no_leak(DISCARD, &ob, &[PROMPT, ME, "cleared"]);
    assert_eq!(stored(&f), before, "the stranger's discard changed a store");

    let (ms, mb) = walk_send(&d, ME, &r).await;
    assert_eq!(ms, 200, "the owner's discard: {mb}");
    let v = body_of(&mb);
    // `GoalStatus::Cleared` is the wire word of a cancelled run.
    assert_eq!(
        (v["runId"].clone(), v["status"].clone()),
        (json!(id), json!("cleared")),
        "{v}"
    );
    let run = f.runs.lock().unwrap()[&id].clone();
    let goal = f.goals.lock().unwrap()[&id].clone();
    assert_eq!(
        (run.version, goal.version),
        (run_version + 1, goal_version + 1),
        "the run and the goal one version higher"
    );
    assert_eq!(
        (
            serde_json::to_value(run.status).unwrap(),
            serde_json::to_value(goal.status).unwrap()
        ),
        (json!("cleared"), json!("cleared")),
        "the stored run and goal are cleared"
    );
    assert_eq!(
        f.events.lock().unwrap().len(),
        events + 1,
        "one status event appended"
    );
    let stops = f.stores.as_ref().unwrap().stops.lock().unwrap().clone();
    assert_eq!(stops.len(), 1, "one stop of the run's execution: {stops:?}");
    assert_eq!(stops[0].0, id);
}

// ---- (c) the message ledger ------------------------------------------------------------------------------------------------------

fn message_of(v: &Value) -> (Value, Value) {
    (
        v["message"]["messageId"].clone(),
        v["message"]["text"].clone(),
    )
}

#[tokio::test]
async fn i646_the_owners_messages_come_from_the_ledger_and_a_stranger_reads_and_writes_none() {
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-msg").await;
    seed_agent(&f, &id);
    seed_message(&f, &id).await;
    let d = deps(&f);
    // The send names the walk's message; the read and the withdrawal name the message the ledger holds.
    let rows = [
        row(&id, MSG, SEND),
        row(&id, MSG, LIST),
        row(&id, SEEDED, GET_ONE),
        row(&id, SEEDED, WITHDRAW),
    ];

    let before = stored(&f);
    for r in &rows {
        let (os, ob) = walk_send(&d, OTHER, r).await;
        assert_not_found(r.label, os, &ob);
        assert_no_leak(
            r.label,
            &ob,
            &[PROMPT, ME, SEEDED_TEXT, MSG_TEXT, "\"seq\""],
        );
    }
    assert_eq!(
        stored(&f),
        before,
        "the stranger's message requests changed a store"
    );

    let (s, b) = walk_send(&d, ME, &rows[0]).await;
    assert_eq!(s, 202, "the ledger admits the message the owner sent: {b}");
    assert_eq!(
        message_of(&body_of(&b)),
        (json!(MSG), json!(MSG_TEXT)),
        "{b}"
    );

    let (s, b) = walk_send(&d, ME, &rows[1]).await;
    assert_eq!(s, 200, "the owner's list: {b}");
    let listed: Vec<(Value, Value)> = body_of(&b)["messages"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| (m["messageId"].clone(), m["text"].clone()))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        listed,
        [
            (json!(SEEDED), json!(SEEDED_TEXT)),
            (json!(MSG), json!(MSG_TEXT))
        ],
        "{b}"
    );

    let (s, b) = walk_send(&d, ME, &rows[2]).await;
    assert_eq!(s, 200, "the owner reads the stored message: {b}");
    assert_eq!(
        message_of(&body_of(&b)),
        (json!(SEEDED), json!(SEEDED_TEXT)),
        "{b}"
    );

    let (s, b) = walk_send(&d, ME, &rows[3]).await;
    assert_eq!(s, 200, "the owner withdraws the stored message: {b}");
    let v = body_of(&b);
    assert_eq!(message_of(&v), (json!(SEEDED), json!(SEEDED_TEXT)), "{v}");
    assert_eq!(v["message"]["state"], "withdrawn", "{v}");
}

// ---- (d) the tag state -----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i646_the_owners_tag_edit_writes_the_stored_index_item_and_a_strangers_is_not_found() {
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-tags").await;
    seed_tag(&f, &id);
    let d = deps(&f);
    let r = row(&id, MSG, TAGS);

    let before = stored(&f);
    let (os, ob) = walk_send(&d, OTHER, &r).await;
    let v = body_of(&ob);
    assert!(
        os == 200
            && v["results"].as_array().map(Vec::len) == Some(1)
            && v["results"][0]["status"] == "not-found"
            && v["results"][0]["tags"].as_array().is_none_or(Vec::is_empty),
        "OTHER was not refused on {TAGS}: {}: {ob}",
        walk_word(os, &ob)
    );
    assert_no_leak(
        TAGS,
        &ob,
        &[PROMPT, ME, SEEDED_TAG, WALK_TAG, "python-calc"],
    );
    assert_eq!(
        stored(&f),
        before,
        "the stranger's tag edit changed a store"
    );

    let (ms, mb) = walk_send(&d, ME, &r).await;
    assert_eq!(ms, 200, "the owner's tag edit: {mb}");
    let v = body_of(&mb);
    let result = &v["results"][0];
    assert_eq!(result["runId"], json!(id), "{v}");
    assert_ne!(result["status"], "not-found", "{v}");
    let tags: Vec<&str> = result["tags"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(
        tags.contains(&WALK_TAG) && tags.contains(&SEEDED_TAG),
        "the result holds the stored tag and the added one: {v}"
    );
    let index = f.stores.as_ref().unwrap().index.lock().unwrap();
    let item = index
        .get(&(ME.to_string(), search_sk(&created_at(&f, &id), &id)))
        .unwrap_or_else(|| panic!("no index item under the owner's partition: {index:?}"));
    assert_eq!(
        item.run_tags_user,
        Some(vec![SEEDED_TAG.to_string(), WALK_TAG.to_string()]),
        "the edit is written under the owner's partition: {item:?}"
    );
    assert!(
        index.keys().all(|(owner, _)| owner == ME),
        "nothing is written under another partition: {index:?}"
    );
}

// ---- (e) the search table --------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i646_the_owners_search_finds_the_stored_run_and_a_strangers_reads_only_its_own_partition()
{
    let f = Fake::with_stores();
    let id = started_run(&f, "k-646-search").await;
    seed_search(&f, &id);
    let d = deps(&f);
    let r = row(&id, MSG, SEARCH);

    let before = stored(&f);
    let (os, ob) = walk_send(&d, OTHER, &r).await;
    let v = body_of(&ob);
    assert!(
        os == 200 && v["hits"].as_array().is_some_and(Vec::is_empty),
        "OTHER was not refused on {SEARCH}: {}: {ob}",
        walk_word(os, &ob)
    );
    assert_no_leak(SEARCH, &ob, &[PROMPT, ME, &id, "python-calc"]);
    assert_eq!(stored(&f), before, "the stranger's search changed a store");
    let reads = |f: &Fake| {
        f.stores
            .as_ref()
            .map(|s| s.search_reads.lock().unwrap().clone())
            .unwrap_or_default()
    };
    assert_eq!(
        reads(&f),
        [owner_pk(OTHER)],
        "the stranger's search read only the stranger's partition"
    );

    let (ms, mb) = walk_send(&d, ME, &r).await;
    assert_eq!(ms, 200, "the owner's search: {mb}");
    let v = body_of(&mb);
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    assert_eq!(hits.len(), 1, "{v}");
    assert_eq!(hits[0]["runId"], json!(id), "{v}");
    assert_eq!(reads(&f).last(), Some(&owner_pk(ME)));
}

// ---- the trigger: without the stores ----------------------------------------------------------------------------------------------

/// The same nine owner requests with the same seeding on the double without the stores answer 503: the stores are what changed the
/// answer. The seeding that needs a store (the ledger's message, the index item, the search item) has none to go to.
#[tokio::test]
async fn i646_without_the_stores_the_owner_gets_503_on_the_nine_rows() {
    let f = Fake::default();
    assert!(f.stores.is_none());
    let id = started_run(&f, "k-646-off").await;
    seed_agent(&f, &id);
    seed_snapshot(&f, &id);
    seed_message(&f, &id).await;
    seed_tag(&f, &id);
    seed_search(&f, &id);
    let d = deps(&f);
    let mut answers = Vec::new();
    for label in NINE {
        let msg = if matches!(label, GET_ONE | WITHDRAW) {
            SEEDED
        } else {
            MSG
        };
        let (s, b) = walk_send(&d, ME, &row(&id, msg, label)).await;
        answers.push(format!("{label}: {}", walk_word(s, &b)));
    }
    let want: Vec<String> = NINE
        .iter()
        .map(|l| format!("{l}: 503 unavailable"))
        .collect();
    assert_eq!(answers, want);
    assert!(f.presigned.lock().unwrap().is_empty());
}

/// Each of the nine rows is a row of the walk, by its label: a row renamed or dropped there fails here.
#[test]
fn i646_the_nine_rows_are_rows_of_the_walk() {
    let rows = walk_rows("01K5ZQ4T8M3N6P7R9S0V1W2X4Y", ART, MSG);
    for label in NINE {
        assert!(
            rows.iter().any(|r| r.label == label),
            "{label} is no row of the walk any more"
        );
    }
}
