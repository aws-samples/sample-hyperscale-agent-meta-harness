//! Issue 1396: a stage may name controller roles (`CONTROLLER_PRINCIPALS`, `Deps::controllers`): IAM role ARNs of the stage's own account.
//! A caller whose principal matches one (an assumed-role session of the role, whatever the role's path) may use, on any run of the stage,
//! every run route an owner may use, and `GET /v1/runs` lists every run of the stage for it. Each write a controller makes on another
//! owner's run is recorded under the acting role: `actingPrincipalArn` on the message, the cancel record and a run it starts from that
//! run (which stays the owner's), and one log line that holds no prompt, message or tag text. A principal the setting does not name keeps
//! per-caller isolation, operators included, and a stage without the setting answers as before. The setting is refused at load when a
//! value is not a role ARN of the stage's account.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{SONNET, World, agent_item, deps, request};
use control_api::lambda::controllers_setting;
use harness_protocol::store::s3;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";
/// The text of a message and of a prompt: neither may reach a log line.
const SECRET_WORDS: &str = "the-private-words-of-the-user";

/// The account of the stage these tests serve: the build's own account.
fn account() -> String {
    E2E_ACCOUNT.to_string()
}
/// Another account, built from parts at run time: the digits of the stage's account turned.
fn other_account() -> String {
    E2E_ACCOUNT
        .chars()
        .rev()
        .collect::<String>()
        .replace('0', "9")
}
/// The controller role as the setting names it, with a path.
fn controller_role() -> String {
    format!(
        "arn:aws:iam::{}:role/automation/neutral-controller",
        account()
    )
}
/// A session of that role, as API Gateway hands the caller: no path.
fn controller() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/neutral-controller/runner",
        account()
    )
}
/// The owner of the runs: a session of another role of the account.
fn owner() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Admin/owner-session",
        account()
    )
}
/// A role of the same account that the setting does not name.
fn stranger() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/neutral-other/someone",
        account()
    )
}
/// An IAM user of the same account.
fn user() -> String {
    format!("arn:aws:iam::{}:user/neutral-user", account())
}

fn world(controllers: &[String]) -> World {
    let w = World::new();
    *w.controllers.lock().unwrap() = controllers.to_vec();
    w.ledger_on.store(true, Ordering::SeqCst);
    w
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

fn start_body() -> Value {
    json!({"prompt": format!("Add percent_change with tests {SECRET_WORDS}"), "target": {"mode": "s3-only"}, "model": SONNET, "rules": []})
}

/// A request through the real handler: status, body and the handler's diagnostics.
async fn call(
    w: &World,
    caller: &str,
    method: &str,
    path: &str,
    body: &str,
    key: Option<&str>,
) -> (u16, Value, Vec<String>) {
    // A query after `?` (`events?shard=0`) goes into the request's query, as API Gateway hands it.
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let pairs: Vec<(&str, &str)> = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .collect();
    let mut r = request(caller, method, path, &pairs, body);
    if let Some(k) = key {
        r.headers.insert("idempotency-key".into(), k.into());
    }
    let (out, logs) = control_api::handler::handle_logged(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

/// The raw body of a request through the real handler.
async fn raw(w: &World, caller: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let out =
        control_api::handler::handle(request(caller, method, path, &[], body), &deps(w)).await;
    (out.status, out.body)
}

/// A run of the owner started through the real handler, so its request, index item and tags are stored by the real code.
async fn owners_run(w: &World, key: &str) -> String {
    // Runs started one after another get ids that sort by their start: never two in one millisecond.
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    let (status, v, _) = call(
        w,
        &owner(),
        "POST",
        "/v1/direct/runs",
        &start_body().to_string(),
        Some(key),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    v["runId"].as_str().unwrap().to_string()
}

/// An active run of the owner with a live session that takes messages.
async fn active_run(w: &World, key: &str) -> String {
    let id = owners_run(w, key).await;
    let mut agent = agent_item(&id, SONNET, "running");
    agent.harness_controls = vec!["message.next".into(), "message.now".into()];
    w.agents.lock().unwrap().push(agent);
    id
}

/// A run of the owner that ended in `status` and delivered a bundle.
async fn ended_run(w: &World, key: &str, status: &str) -> String {
    let id = owners_run(w, key).await;
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&id).unwrap();
        run.status = serde_json::from_value(json!(status)).unwrap();
        if status == "paused" {
            run.status_reason = Some("total_time: the run used the total time it was given".into());
            run.resume_mode = Some(harness_protocol::goal::ResumeMode::FollowUp);
        }
    }
    w.put_object(&s3::verified_bundle_key(&id), bundle(HEAD, &id));
    id
}

/// The log lines of a controller's writes.
fn controller_lines(logs: &[String]) -> Vec<&String> {
    logs.iter()
        .filter(|l| l.contains("controller write"))
        .collect()
}

/// The write wrote exactly one log line, which names the route, the run, the owner and the acting role, and no user text.
fn one_line(logs: &[String], route: &str, run: &str) {
    let lines = controller_lines(logs);
    assert_eq!(lines.len(), 1, "one line per write: {logs:#?}");
    let line = lines[0];
    for part in [
        route,
        run,
        owner().as_str(),
        controller().as_str(),
        controller_role().as_str(),
    ] {
        assert!(line.contains(part), "{part} is not in {line}");
    }
    assert!(
        !line.contains(SECRET_WORDS),
        "no user text in the log: {line}"
    );
}

fn message_body(id: &str) -> String {
    json!({"messageId": id, "text": format!("look again {SECRET_WORDS}"), "mode": "next"})
        .to_string()
}

// ---- reads ----------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1396_a_controller_reads_the_detail_events_messages_and_artifacts_of_another_owners_run() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-read").await;
    for path in [
        format!("/v1/runs/{id}"),
        format!("/v1/runs/{id}/events?shard=0"),
        format!("/v1/runs/{id}/messages"),
        format!("/v1/runs/{id}/artifacts"),
    ] {
        let (status, v, logs) = call(&w, &controller(), "GET", &path, "", None).await;
        assert_eq!(status, 200, "TRIGGER: a controller reads {path}: {v}");
        assert!(
            controller_lines(&logs).is_empty(),
            "a read writes no controller line: {logs:?}"
        );
    }
    let (status, v, _) = call(
        &w,
        &controller(),
        "GET",
        &format!("/v1/runs/{id}"),
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["summary"]["ownerPrincipalArn"],
        json!(owner()),
        "the run stays the owner's: {v}"
    );
}

#[tokio::test]
async fn i1396_a_controller_finds_every_run_of_the_stage_in_its_list_newest_first() {
    let w = world(&[controller_role()]);
    let a = owners_run(&w, "k-a").await;
    let mine = {
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        let (status, v, _) = call(
            &w,
            &controller(),
            "POST",
            "/v1/direct/runs",
            &start_body().to_string(),
            Some("k-c"),
        )
        .await;
        assert_eq!(status, 201, "{v}");
        v["runId"].as_str().unwrap().to_string()
    };
    let b = owners_run(&w, "k-b").await;
    let (status, v, _) = call(&w, &controller(), "GET", "/v1/runs", "", None).await;
    assert_eq!(status, 200, "{v}");
    let ids: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![b.as_str(), mine.as_str(), a.as_str()],
        "TRIGGER: every run of the stage, newest first: {v}"
    );
    // Each row is joined with the index item of its own owner's partition: the prompt head of the owner's runs is there.
    let row = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == a.as_str())
        .unwrap();
    assert!(
        row["title"]
            .as_str()
            .is_some_and(|t| t.contains("percent_change")),
        "{row}"
    );
    // The run owner's list is unchanged: only the owner's runs.
    let (status, v, _) = call(&w, &owner(), "GET", "/v1/runs", "", None).await;
    assert_eq!(status, 200, "{v}");
    let ids: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![b.as_str(), a.as_str()], "{v}");
}

#[tokio::test]
async fn i1396_the_controllers_list_pages_with_a_token_bound_to_the_caller() {
    let w = world(&[controller_role()]);
    for n in 0..(chat_support::PAGE + 3) {
        w.add_run(chat_support::run_item(
            &chat_support::ulid(n as u64),
            &owner(),
            "complete",
            &chat_support::at(n as u64),
            json!({"mode": "s3-only"}),
        ));
    }
    let (status, first, _) = call(&w, &controller(), "GET", "/v1/runs", "", None).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        first["runs"].as_array().unwrap().len(),
        chat_support::PAGE,
        "TRIGGER: a full page"
    );
    let token = first["nextToken"].as_str().unwrap().to_string();
    let mut r = request(
        &controller(),
        "GET",
        "/v1/runs",
        &[("nextToken", token.as_str())],
        "",
    );
    let out = control_api::handler::handle(r.clone(), &deps(&w)).await;
    let second: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!(out.status, 200, "{second}");
    assert_eq!(second["runs"].as_array().unwrap().len(), 3, "{second}");
    assert!(
        second.get("nextToken").is_none_or(Value::is_null),
        "{second}"
    );
    assert_eq!(
        second["runs"][2]["runId"],
        json!(chat_support::ulid(0)),
        "the oldest last"
    );
    // Another caller cannot use the token.
    r.caller_arn = Some(stranger());
    let out = control_api::handler::handle(r, &deps(&w)).await;
    assert_eq!(out.status, 400, "{}", out.body);
}

// ---- writes ---------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1396_a_controllers_message_to_another_owners_run_names_the_acting_role_and_writes_one_line()
 {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-msg").await;
    let mid = "01M9ZQ0000000000000000M396";
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/messages"),
        &message_body(mid),
        None,
    )
    .await;
    assert_eq!(status, 202, "TRIGGER: a controller sends a message: {v}");
    assert_eq!(
        v["message"]["actingPrincipalArn"],
        json!(controller()),
        "{v}"
    );
    one_line(&logs, "POST /v1/runs/{runId}/messages", &id);
    // What `ham watch` reads, for the owner and for the controller: the list of the run's messages names the sender.
    for reader in [owner(), controller()] {
        let (status, page, _) = call(
            &w,
            &reader,
            "GET",
            &format!("/v1/runs/{id}/messages"),
            "",
            None,
        )
        .await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(
            page["messages"][0]["actingPrincipalArn"],
            json!(controller()),
            "{page}"
        );
    }
    // The withdrawal is a write too, with its own line.
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/messages/{mid}/withdraw"),
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["message"]["state"], json!("withdrawn"), "{v}");
    one_line(
        &logs,
        "POST /v1/runs/{runId}/messages/{messageId}/withdraw",
        &id,
    );
}

#[tokio::test]
async fn i1396_the_owners_own_message_answers_as_the_base_does() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-own").await;
    let mid = "01M9ZQ0000000000000000M397";
    let (status, body) = raw(
        &w,
        &owner(),
        "POST",
        &format!("/v1/runs/{id}/messages"),
        &message_body(mid),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert!(
        !body.contains("actingPrincipalArn"),
        "a message of the run owner names no sender: {body}"
    );
    let (status, body) = raw(&w, &owner(), "GET", &format!("/v1/runs/{id}/messages"), "").await;
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("actingPrincipalArn"), "{body}");
    let (_, _, logs) = call(
        &w,
        &owner(),
        "GET",
        &format!("/v1/runs/{id}/messages/{mid}"),
        "",
        None,
    )
    .await;
    assert!(controller_lines(&logs).is_empty(), "{logs:?}");
}

#[tokio::test]
async fn i1396_a_controllers_cancel_is_recorded_under_the_acting_role() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-cancel").await;
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/cancel"),
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "TRIGGER: a controller cancels: {v}");
    assert_eq!(
        v["cancel"]["actingPrincipalArn"],
        json!(controller()),
        "{v}"
    );
    one_line(&logs, "POST /v1/runs/{runId}/cancel", &id);
    // The `cancel-recorded` event `ham watch` reads carries the same member.
    let events = w.events.lock().unwrap().clone();
    let recorded = events
        .iter()
        .find(|e| matches!(&e.payload, harness_protocol::envelope::Payload::Inline { value } if value["kind"] == "cancel-recorded"))
        .expect("the cancel event");
    let harness_protocol::envelope::Payload::Inline { value } = &recorded.payload else {
        unreachable!()
    };
    assert_eq!(value["actingPrincipalArn"], json!(controller()), "{value}");
}

#[tokio::test]
async fn i1396_a_controllers_discard_writes_its_line() {
    let w = world(&[controller_role()]);
    let id = owners_run(&w, "k-discard").await;
    let mut r = request(
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/cancel"),
        &[("discard", "true")],
        "",
    );
    r.headers.clear();
    let (out, logs) = control_api::handler::handle_logged(r, &deps(&w)).await;
    assert_eq!(out.status, 200, "TRIGGER: {}", out.body);
    assert!(out.body.contains("cleared"), "{}", out.body);
    one_line(&logs, "POST /v1/runs/{runId}/cancel", &id);
}

#[tokio::test]
async fn i1396_the_owners_own_cancel_answers_as_the_base_does() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-own-cancel").await;
    let (status, body) = raw(&w, &owner(), "POST", &format!("/v1/runs/{id}/cancel"), "").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("\"cancel\"") && !body.contains("actingPrincipalArn"),
        "{body}"
    );
    let events = format!("{:?}", w.events.lock().unwrap());
    assert!(!events.contains("actingPrincipalArn"), "{events}");
}

/// The new run a controller started from another owner's run: the owner's, with the controller as `actingPrincipalArn`, in the owner's
/// list and detail, and with its index item in the owner's partition.
async fn owned_by_the_owner_and_acted_by_the_controller(w: &World, new: &str, source: &str) {
    let stored = w.runs.lock().unwrap().get(new).cloned().unwrap();
    assert_eq!(
        stored.owner_principal_arn,
        owner(),
        "the run stays the owner's"
    );
    assert_eq!(
        stored.acting_principal_arn.as_deref(),
        Some(controller().as_str())
    );
    assert_eq!(stored.continue_from.as_deref(), Some(source));
    let (status, list, _) = call(w, &owner(), "GET", "/v1/runs", "", None).await;
    assert_eq!(status, 200, "{list}");
    let row = list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == new)
        .expect("in the owner's list");
    assert_eq!(row["actingPrincipalArn"], json!(controller()), "{row}");
    let (status, detail, _) = call(w, &owner(), "GET", &format!("/v1/runs/{new}"), "", None).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(
        detail["summary"]["actingPrincipalArn"],
        json!(controller()),
        "{detail}"
    );
    assert!(
        w.indexed(&owner()).iter().any(|i| i.run_id == new),
        "the index item is in the owner's partition"
    );
    assert!(!w.indexed(&controller()).iter().any(|i| i.run_id == new));
}

#[tokio::test]
async fn i1396_a_controller_continues_from_another_owners_run_and_the_run_stays_the_owners() {
    let w = world(&[controller_role()]);
    let source = ended_run(&w, "k-src", "complete").await;
    let mut b = start_body();
    b["continueFrom"] = json!({"runId": source});
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        "/v1/direct/runs",
        &b.to_string(),
        Some("k-follow"),
    )
    .await;
    assert_eq!(
        status, 201,
        "TRIGGER: a controller continues another owner's run: {v}"
    );
    let new = v["runId"].as_str().unwrap().to_string();
    owned_by_the_owner_and_acted_by_the_controller(&w, &new, &source).await;
    one_line(&logs, "POST /v1/direct/runs", &source);
    // The same key again returns the same run.
    let (status, again, _) = call(
        &w,
        &controller(),
        "POST",
        "/v1/direct/runs",
        &b.to_string(),
        Some("k-follow"),
    )
    .await;
    assert_eq!(
        (status, again["runId"].as_str()),
        (201, Some(new.as_str())),
        "{again}"
    );
}

#[tokio::test]
async fn i1396_a_controller_resumes_another_owners_run() {
    let w = world(&[controller_role()]);
    let source = ended_run(&w, "k-paused", "paused").await;
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{source}/resume"),
        "{}",
        Some("resume-k"),
    )
    .await;
    assert_eq!(status, 201, "TRIGGER: a controller resumes: {v}");
    let new = v["runId"].as_str().unwrap().to_string();
    owned_by_the_owner_and_acted_by_the_controller(&w, &new, &source).await;
    one_line(&logs, "POST /v1/runs/{runId}/resume", &source);
}

#[tokio::test]
async fn i1396_a_controller_retries_another_owners_blocked_run() {
    let w = world(&[controller_role()]);
    let source = ended_run(&w, "k-blocked", "blocked").await;
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{source}/retry"),
        "{}",
        Some("retry-k"),
    )
    .await;
    assert_eq!(status, 201, "TRIGGER: a controller retries: {v}");
    let new = v["runId"].as_str().unwrap().to_string();
    owned_by_the_owner_and_acted_by_the_controller(&w, &new, &source).await;
    one_line(&logs, "POST /v1/runs/{runId}/retry", &source);
}

#[tokio::test]
async fn i1396_a_run_the_controller_starts_fresh_is_its_own_with_no_member() {
    let w = world(&[controller_role()]);
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        "/v1/direct/runs",
        &start_body().to_string(),
        Some("k-fresh"),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let stored = w
        .runs
        .lock()
        .unwrap()
        .get(v["runId"].as_str().unwrap())
        .cloned()
        .unwrap();
    assert_eq!(stored.owner_principal_arn, controller());
    assert_eq!(stored.acting_principal_arn, None);
    assert!(controller_lines(&logs).is_empty(), "{logs:?}");
}

#[tokio::test]
async fn i1396_a_controller_tags_another_owners_run_in_the_owners_partition() {
    let w = world(&[controller_role()]);
    let id = owners_run(&w, "k-tag").await;
    let body = json!({"edits": [{"runId": id, "add": ["reviewed"]}]}).to_string();
    let (status, v, logs) = call(&w, &controller(), "POST", "/v1/tags/edit", &body, None).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["results"][0]["status"],
        json!("ok"),
        "TRIGGER: a controller tags another owner's run: {v}"
    );
    one_line(&logs, "POST /v1/tags/edit", &id);
    assert!(
        !controller_lines(&logs)[0].contains("reviewed"),
        "no tag text in the log"
    );
    let writes = w.tag_writes.lock().unwrap().clone();
    assert!(
        writes.iter().any(|(o, r, _)| o == &owner() && r == &id),
        "the owner's partition: {writes:?}"
    );
}

#[tokio::test]
async fn i1396_a_controllers_watch_ack_on_another_owners_run_writes_its_line() {
    let w = world(&[controller_role()]);
    let id = owners_run(&w, "k-ack").await;
    w.runs.lock().unwrap().get_mut(&id).unwrap().watch_session = Some("nightly".into());
    let body =
        json!({"session": "nightly", "transitionId": "01M9ZQ0000000000000000T396"}).to_string();
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/watch/ack"),
        &body,
        None,
    )
    .await;
    assert_eq!(status, 200, "TRIGGER: {v}");
    one_line(&logs, "POST /v1/runs/{runId}/watch/ack", &id);
}

// ---- isolation ------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1396_a_principal_the_setting_does_not_name_keeps_per_caller_isolation() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-iso").await;
    let own = {
        let (status, v, _) = call(
            &w,
            &stranger(),
            "POST",
            "/v1/direct/runs",
            &start_body().to_string(),
            Some("k-own-s"),
        )
        .await;
        assert_eq!(status, 201, "{v}");
        v["runId"].as_str().unwrap().to_string()
    };
    for who in [stranger(), user()] {
        for (method, path) in [
            ("GET", format!("/v1/runs/{id}")),
            ("GET", format!("/v1/runs/{id}/events?shard=0")),
            ("GET", format!("/v1/runs/{id}/messages")),
            ("POST", format!("/v1/runs/{id}/cancel")),
            ("POST", format!("/v1/runs/{id}/messages")),
        ] {
            let body = if path.ends_with("/messages") && method == "POST" {
                message_body("01M9ZQ0000000000000000M398")
            } else {
                String::new()
            };
            let (status, v, logs) = call(&w, &who, method, &path, &body, None).await;
            assert_eq!(status, 404, "{who} {method} {path}: {v}");
            assert!(controller_lines(&logs).is_empty());
        }
    }
    let (status, v, _) = call(&w, &stranger(), "GET", "/v1/runs", "", None).await;
    assert_eq!(status, 200, "{v}");
    let ids: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![own.as_str()], "only its own runs: {v}");
    assert_eq!(
        w.scans.load(Ordering::SeqCst),
        0,
        "no scan of the stage for a caller that is no controller"
    );
}

#[tokio::test]
async fn i1396_an_operator_that_is_no_controller_still_gets_404_under_runs() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-op").await;
    let mut d = deps(&w);
    d.operators = vec![stranger()];
    let out = control_api::handler::handle(
        request(&stranger(), "GET", &format!("/v1/runs/{id}"), &[], ""),
        &d,
    )
    .await;
    assert_eq!(out.status, 404, "{}", out.body);
    let out = control_api::handler::handle(
        request(&stranger(), "GET", &format!("/v1/admin/runs/{id}"), &[], ""),
        &d,
    )
    .await;
    assert_eq!(
        out.status, 200,
        "the operator's own read stays: {}",
        out.body
    );
}

#[tokio::test]
async fn i1396_without_the_setting_every_route_answers_as_the_base_does() {
    let w = world(&[]);
    let id = active_run(&w, "k-none").await;
    for (method, path) in [
        ("GET", format!("/v1/runs/{id}")),
        ("GET", format!("/v1/runs/{id}/messages")),
        ("POST", format!("/v1/runs/{id}/cancel")),
    ] {
        let (status, v, _) = call(&w, &controller(), method, &path, "", None).await;
        assert_eq!(
            status, 404,
            "no controller on this stage: {method} {path}: {v}"
        );
    }
    let (status, v, _) = call(&w, &controller(), "GET", "/v1/runs", "", None).await;
    assert_eq!(
        (status, v["runs"].as_array().map(Vec::len)),
        (200, Some(0)),
        "{v}"
    );
    assert_eq!(w.scans.load(Ordering::SeqCst), 0);
    let (status, body) = raw(&w, &owner(), "GET", &format!("/v1/runs/{id}"), "").await;
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("actingPrincipalArn"), "{body}");
}

// ---- the setting ----------------------------------------------------------------------------------------------------------------

#[test]
fn i1396_the_setting_takes_role_arns_of_the_stages_account() {
    assert_eq!(controllers_setting("", &account()), Ok(vec![]));
    assert_eq!(controllers_setting(" , ", &account()), Ok(vec![]));
    let plain = format!("arn:aws:iam::{}:role/neutral-controller", account());
    assert_eq!(
        controllers_setting(&format!("{plain}, {}", controller_role()), &account()),
        Ok(vec![plain, controller_role()])
    );
}

#[test]
fn i1396_the_setting_refuses_another_account_a_user_an_sts_arn_and_a_wildcard_with_the_value() {
    let bad = [
        format!("arn:aws:iam::{}:role/neutral-controller", other_account()),
        format!("arn:aws:iam::{}:user/neutral-user", account()),
        format!(
            "arn:aws:sts::{}:assumed-role/neutral-controller/runner",
            account()
        ),
        format!("arn:aws:iam::{}:role/neutral-*", account()),
        format!("arn:aws:iam::{}:role/", account()),
        "neutral-controller".to_string(),
    ];
    for value in bad {
        let e = controllers_setting(&value, &account())
            .expect_err(&format!("TRIGGER: {value} is refused"));
        assert!(
            e.contains(&value) && e.starts_with("CONTROLLER_PRINCIPALS: "),
            "{e}"
        );
        assert_eq!(e.matches(". ").count(), 0, "one sentence: {e}");
    }
}

#[tokio::test]
async fn i1396_a_session_of_a_listed_role_with_a_path_matches_and_another_roles_session_does_not() {
    let w = world(&[controller_role()]);
    let id = owners_run(&w, "k-path").await;
    let (status, _, _) = call(
        &w,
        &controller(),
        "GET",
        &format!("/v1/runs/{id}"),
        "",
        None,
    )
    .await;
    assert_eq!(
        status, 200,
        "TRIGGER: the session of the role with a path matches"
    );
    let near = format!(
        "arn:aws:sts::{}:assumed-role/neutral-controller-2/runner",
        account()
    );
    let (status, _, _) = call(&w, &near, "GET", &format!("/v1/runs/{id}"), "", None).await;
    assert_eq!(status, 404, "a role whose name only starts the same");
    let elsewhere = format!(
        "arn:aws:sts::{}:assumed-role/neutral-controller/runner",
        other_account()
    );
    let (status, _, _) = call(&w, &elsewhere, "GET", &format!("/v1/runs/{id}"), "", None).await;
    assert_eq!(status, 404, "the same role name in another account");
}

#[tokio::test]
async fn i1396_a_controllers_answer_to_another_owners_question_writes_its_line() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-input").await;
    let req = "01M9ZQ0000000000000000Q396";
    let mut q = chat_support::question(&id, req, &control_api::ids::now_rfc3339());
    if let harness_protocol::envelope::Payload::Inline { value } = &mut q.payload {
        value["expiresAt"] = json!(control_api::ids::rfc3339(4_102_444_800));
    }
    w.add_events([q]);
    let body = json!({"requestId": req, "action": "continue_with_prompt", "text": format!("go on {SECRET_WORDS}")}).to_string();
    let (status, v, logs) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/input"),
        &body,
        None,
    )
    .await;
    assert_eq!(status, 202, "TRIGGER: a controller answers: {v}");
    one_line(&logs, "POST /v1/runs/{runId}/input", &id);
    // The run owner's answer to the same question writes no line.
    let (_, _, logs) = call(
        &w,
        &owner(),
        "POST",
        &format!("/v1/runs/{id}/input"),
        &body,
        None,
    )
    .await;
    assert!(controller_lines(&logs).is_empty(), "{logs:?}");
}

// ---- the controller's list: its edges ----------------------------------------------------------------------------------------

/// `GET /v1/runs` for `caller` through `list_rows` with the given budgets.
async fn list_with(
    w: &World,
    caller: &str,
    query: &[(&str, &str)],
    budgets: control_api::run_index::Budgets,
) -> (u16, Value, Vec<String>) {
    let r = request(caller, "GET", "/v1/runs", query, "");
    let (out, logs) = control_api::run_index::list_rows(&r, caller, &deps(w), budgets).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

fn many_runs(w: &World, owners: &[String], n: usize) {
    for i in 0..n {
        w.add_run(chat_support::run_item(
            &chat_support::ulid(i as u64),
            &owners[i % owners.len()],
            "complete",
            &chat_support::at(i as u64),
            json!({"mode": "s3-only"}),
        ));
    }
}

#[tokio::test]
async fn i1396_a_scan_of_the_stage_that_does_not_end_in_the_lists_time_is_unavailable() {
    let w = world(&[controller_role()]);
    many_runs(&w, &[owner()], chat_support::PAGE + 1);
    let budgets = control_api::run_index::Budgets {
        scan: std::time::Duration::ZERO,
        total: std::time::Duration::from_secs(12),
    };
    let (status, v, logs) = list_with(&w, &controller(), &[], budgets).await;
    assert_eq!(status, 503, "{v}");
    assert!(
        logs.iter()
            .any(|l| l.contains("did not end within the list's time")),
        "{logs:?}"
    );
    assert_eq!(
        w.scans.load(Ordering::SeqCst),
        1,
        "one page, then the deadline"
    );
}

#[tokio::test]
async fn i1396_a_token_that_is_not_one_of_the_controllers_list_is_refused() {
    let w = world(&[controller_role()]);
    many_runs(&w, &[owner()], 3);
    for bad in [
        "not base64 !",
        "bm90IGpzb24",
        "eyJvIjoibmV1dHJhbCIsIm4iOjF9",
    ] {
        let (status, v, _) = list_with(
            &w,
            &controller(),
            &[("nextToken", bad)],
            control_api::run_index::Budgets::DEFAULT,
        )
        .await;
        assert_eq!(status, 400, "{bad}: {v}");
        assert_eq!(v["code"], json!("bad-request"), "{v}");
    }
}

#[tokio::test]
async fn i1396_the_controllers_list_takes_the_filter_and_joins_each_owner_once() {
    let w = world(&[controller_role()]);
    let a = owners_run(&w, "k-fa").await;
    let b = {
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        let (status, v, _) = call(
            &w,
            &stranger(),
            "POST",
            "/v1/direct/runs",
            &start_body().to_string(),
            Some("k-fb"),
        )
        .await;
        assert_eq!(status, 201, "{v}");
        v["runId"].as_str().unwrap().to_string()
    };
    let (status, v, _) = list_with(
        &w,
        &controller(),
        &[("q", "percent_change")],
        control_api::run_index::Budgets::DEFAULT,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    let ids: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![b.as_str(), a.as_str()],
        "both owners' runs, each with its own index item: {v}"
    );
}

#[tokio::test]
async fn i1396_an_index_read_that_fails_leaves_the_controllers_rows_bare_and_says_so() {
    let w = world(&[controller_role()]);
    let id = owners_run(&w, "k-down").await;
    w.index_read_down.store(true, Ordering::SeqCst);
    let (status, v, logs) = list_with(
        &w,
        &controller(),
        &[],
        control_api::run_index::Budgets::DEFAULT,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["runs"][0]["runId"], json!(id), "{v}");
    assert!(v["runs"][0].get("title").is_none(), "a bare row: {v}");
    assert!(logs.iter().any(|l| l.starts_with("run index:")), "{logs:?}");
}

/// A repeated cancel answers the first cancel's record: its time, and its actor. After a cancel of the run owner, a controller's repeat
/// names no acting role, because the controller did not make the cancel that stands; after a controller's cancel, the owner's repeat
/// leaves the role out as well, and the event of the first cancel keeps it.
#[tokio::test]
async fn i1396_a_repeated_cancel_names_no_actor_of_its_own() {
    let w = world(&[controller_role()]);
    let id = active_run(&w, "k-repeat").await;
    let (status, first) = raw(&w, &owner(), "POST", &format!("/v1/runs/{id}/cancel"), "").await;
    assert_eq!(status, 200, "{first}");
    let (status, again, _) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{id}/cancel"),
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{again}");
    assert!(
        again["cancel"].get("actingPrincipalArn").is_none(),
        "the cancel that stands is the owner's: {again}"
    );
    let other = active_run(&w, "k-repeat-2").await;
    let (status, first, _) = call(
        &w,
        &controller(),
        "POST",
        &format!("/v1/runs/{other}/cancel"),
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        first["cancel"]["actingPrincipalArn"],
        json!(controller()),
        "{first}"
    );
    let (status, again) = raw(
        &w,
        &owner(),
        "POST",
        &format!("/v1/runs/{other}/cancel"),
        "",
    )
    .await;
    assert_eq!(status, 200, "{again}");
    assert!(!again.contains("actingPrincipalArn"), "{again}");
}
