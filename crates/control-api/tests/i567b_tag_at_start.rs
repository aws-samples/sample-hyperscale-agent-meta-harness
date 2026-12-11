//! Issue 567: a start that carries `tags` (`ham "<prompt>" --tag kind:value`) leaves them as the tags the person added to the run: control-api
//! plans them with the rules of a tag edit (`runtag::edit::start_tags`, the `apply_edit` of `/tag`) before anything is written, and stores the
//! person's list (`runTagsUser`) of the run's search item in one conditional write right after the Run item exists and before the run starts.
//! The run list and its search show them as tags the person added. A tag the service refuses is a 422 with the rule's text and no run; a
//! start without the member writes no tag attribute, and a follow-up starts with its parent's lists and the tags it names.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, get, post, request, run_item};
use ham_core::run_index::RunIndexItem;
use ham_core::runtag::grammar::Reason;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const SOURCE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const SOURCE_AT: &str = "2026-10-15T13:00:00Z";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn body() -> Value {
    json!({"prompt": "Add a CSV export of the invoices", "target": {"mode": "s3-only"}, "model": SONNET, "rules": []})
}

fn tagged(tags: &[&str]) -> Value {
    let mut b = body();
    b["tags"] = json!(tags);
    b
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

async fn send(w: &World, key: &str, path: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn start(w: &World, key: &str, b: &Value) -> String {
    let (status, v) = send(w, key, "/v1/direct/runs", b).await;
    assert_eq!(status, 201, "{v}");
    v["runId"].as_str().unwrap().to_string()
}

fn item(w: &World, run: &str) -> RunIndexItem {
    w.indexed(ME)
        .into_iter()
        .find(|i| i.run_id == run)
        .unwrap_or_else(|| panic!("no search item for {run}"))
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
    assert!(
        w.tag_writes.lock().unwrap().is_empty(),
        "no tag was written"
    );
}

async fn rows(w: &World, query: &[(&str, &str)]) -> Value {
    let (status, v) = get(w, ME, "/v1/runs", query).await;
    assert_eq!(status, 200, "{v}");
    v
}

fn row<'a>(list: &'a Value, run: &str) -> Option<&'a Value> {
    list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run)
}

/// A finished run of `ME` whose verified bundle names `HEAD`, with the person's lists `user` and `off` on its search item.
fn world_with_source(user: &[&str], off: &[&str]) -> World {
    let w = World::new();
    w.add_run(run_item(
        SOURCE,
        ME,
        "complete",
        SOURCE_AT,
        json!({"mode": "s3-only"}),
    ));
    let mut b = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{SOURCE}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    w.put_object(&s3::verified_bundle_key(SOURCE), b);
    w.add_index(
        ME,
        RunIndexItem {
            run_id: SOURCE.into(),
            created_at: SOURCE_AT.into(),
            prompt_head: "Write the parser".into(),
            repository: "s3-only".into(),
            last_activity: SOURCE_AT.into(),
            run_tags: Some(strs(&["tech:python"])),
            run_tags_user: Some(strs(user)),
            run_tags_off: Some(strs(off)),
            run_tags_rev: Some(2),
            ..RunIndexItem::default()
        },
    );
    w
}

#[tokio::test]
async fn i567b_a_start_with_tags_stores_them_as_the_person_s_tags_before_the_run_starts() {
    let w = World::new();
    let run = start(&w, "k-1", &tagged(&["topic:csv-export", "tech:rust"])).await;
    let i = item(&w, &run);
    assert_eq!(
        i.run_tags_user,
        Some(strs(&["topic:csv-export", "tech:rust"]))
    );
    assert_eq!(i.run_tags, None, "never the automatic list");
    assert_eq!(i.run_tags_at, None, "the automatic step still runs");
    assert_eq!(i.run_tags_off, None);
    assert_eq!(i.run_tags_rev, Some(1));
    assert_eq!(w.tag_writes.lock().unwrap().len(), 1);
    // The tags are on the item before the run's execution starts, so the tag branch of the run finds them.
    let calls = w.calls.lock().unwrap().clone();
    let wrote = calls
        .iter()
        .position(|c| c == &format!("put_run_tags {run}"));
    let started = calls.iter().position(|c| c == &format!("start {run}"));
    assert!(wrote.is_some() && wrote < started, "{calls:?}");
    // The run's summary names the tags of its start.
    let (status, v) = get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["summary"]["startTags"],
        json!(["topic:csv-export", "tech:rust"])
    );
}

#[tokio::test]
async fn i567b_the_list_and_its_search_show_them_as_tags_the_person_added() {
    let w = World::new();
    let run = start(&w, "k-1", &tagged(&["topic:csv-export", "tech:rust"])).await;
    let other = start(&w, "k-2", &body()).await;
    let list = rows(&w, &[]).await;
    let r = row(&list, &run).unwrap();
    assert_eq!(r["tags"], json!(["topic:csv-export", "tech:rust"]), "{r}");
    assert!(r.get("tagsFromParent").is_none(), "{r}");
    // The automatic step lands later: the person's tags stay first, and one the model also wrote is shown once, as the person's.
    let i = item(&w, &run);
    let auto = ham_core::runtag::dynamo::auto_update(
        &run,
        &i.created_at,
        &strs(&["tech:rust", "topic:invoices"]),
        &[],
        "2026-12-10T10:00:00Z",
        None,
    );
    let stored = w.runs.lock().unwrap().get(&run).cloned().unwrap();
    use control_api::handler::Store as _;
    (&w).put_run_tags(ME, &stored, &auto).await.unwrap();
    let list = rows(&w, &[]).await;
    let r = row(&list, &run).unwrap();
    assert_eq!(
        r["tags"],
        json!(["topic:csv-export", "tech:rust", "topic:invoices"]),
        "{r}"
    );
    // The search of the list finds the run by its tag, and only that run.
    let found = rows(&w, &[("q", "csv-export")]).await;
    assert!(row(&found, &run).is_some(), "{found}");
    assert!(row(&found, &other).is_none(), "{found}");
}

#[tokio::test]
async fn i567b_a_tag_the_service_refuses_is_422_with_the_rule_s_text_and_no_run() {
    // A credential shape the protocol's own check takes (lowercase, hyphens) and the rules of an edit refuse; built at run time.
    let key_like = format!("topic:{}{}", "glpat-", "abcd-efgh-ijkl-mnop");
    for path in ["/v1/direct/runs", "/v1/direct/runs/check"] {
        let w = World::new();
        let (status, v) = send(&w, "k-1", path, &tagged(&["topic:billing", &key_like])).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (422, Some("invalid-tags")),
            "{path}: {v}"
        );
        let message = v["message"].as_str().unwrap();
        assert!(
            message.contains(Reason::CredentialShape.message()),
            "{path}: {message}"
        );
        assert!(
            !message.contains(&key_like),
            "the tag is not printed back: {message}"
        );
        untouched(&w);
    }
    // A list past the protocol's own check stays its 400.
    let w = World::new();
    let many: Vec<String> = (0..13).map(|i| format!("topic:area-{i}")).collect();
    let mut b = body();
    b["tags"] = json!(many);
    let (status, v) = send(&w, "k-1", "/v1/direct/runs", &b).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("invalid-request")),
        "{v}"
    );
    untouched(&w);
}

/// Guard (green on the base too): a start without the member writes no tag attribute.
#[tokio::test]
async fn i567b_a_start_without_the_member_writes_no_tag_attribute() {
    let w = World::new();
    let run = start(&w, "k-1", &body()).await;
    let i = item(&w, &run);
    assert_eq!(
        (
            &i.run_tags,
            &i.run_tags_user,
            &i.run_tags_off,
            i.run_tags_rev,
            &i.run_tags_inh
        ),
        (&None, &None, &None, None, &None)
    );
    assert!(w.tag_writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i567b_a_follow_up_starts_with_its_parent_s_lists_and_the_tags_it_names() {
    let w = world_with_source(&["topic:parser"], &["topic:old"]);
    let mut b = tagged(&["topic:csv-export", "topic:old"]);
    b["continueFrom"] = json!({"runId": SOURCE});
    let run = start(&w, "k-1", &b).await;
    let i = item(&w, &run);
    // The parent's person-added tags first, then the new ones; a tag the parent's person removed and this start names again is back.
    assert_eq!(
        i.run_tags_user,
        Some(strs(&["topic:parser", "topic:csv-export", "topic:old"]))
    );
    assert_eq!(i.run_tags_off, None);
    assert_eq!(
        i.run_tags_inh.as_deref(),
        Some(SOURCE),
        "the copy of the parent's lists is done"
    );
    assert_eq!(
        i.run_tags, None,
        "the parent's automatic tags stay the tag branch's to carry"
    );
    let list = rows(&w, &[]).await;
    assert_eq!(
        row(&list, &run).unwrap()["tags"],
        json!(["topic:parser", "topic:csv-export", "topic:old"])
    );
}

#[tokio::test]
async fn i567b_a_repeat_of_the_start_writes_the_tags_once_and_an_edit_in_between_stands() {
    let w = World::new();
    let b = tagged(&["topic:csv-export"]);
    let run = start(&w, "k-1", &b).await;
    let (status, v, _) = post(
        &w,
        ME,
        "/v1/tags/edit",
        &[],
        &json!({"edits": [{"runId": run, "remove": ["topic:csv-export"]}]}).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["results"][0]["status"], "ok", "{v}");
    assert_eq!(
        start(&w, "k-1", &b).await,
        run,
        "the same key is the same run"
    );
    let i = item(&w, &run);
    assert_eq!(i.run_tags_user, None, "{i:?}");
    assert_eq!(i.run_tags_off, Some(strs(&["topic:csv-export"])), "{i:?}");
}

#[tokio::test]
async fn i567b_a_held_start_stores_its_tags_before_the_hold() {
    let w = World::new();
    w.add_run(run_item(
        SOURCE,
        ME,
        "active",
        SOURCE_AT,
        json!({"mode": "s3-only"}),
    ));
    let mut b = tagged(&["topic:billing"]);
    b["startWhen"] = json!({"afterRun": SOURCE});
    let run = start(&w, "k-1", &b).await;
    assert_eq!(w.held.lock().unwrap().len(), 1);
    assert_eq!(item(&w, &run).run_tags_user, Some(strs(&["topic:billing"])));
}

#[tokio::test]
async fn i567b_a_tag_write_the_store_refuses_starts_nothing_and_the_same_start_again_does() {
    let w = World::new();
    w.tag_write_down.store(true, Ordering::SeqCst);
    let b = tagged(&["topic:billing"]);
    let (status, v) = send(&w, "k-1", "/v1/direct/runs", &b).await;
    assert_eq!(status, 503, "{v}");
    assert!(
        w.started.lock().unwrap().is_empty(),
        "no run started without its tags"
    );
    w.tag_write_down.store(false, Ordering::SeqCst);
    let run = start(&w, "k-1", &b).await;
    assert_eq!(item(&w, &run).run_tags_user, Some(strs(&["topic:billing"])));
    assert_eq!(w.started.lock().unwrap().len(), 1);
}

// ---- review of D567b: a retry or a resume sends the stored request, whose tags are already on the run it names ----------------

/// One `POST /v1/tags/edit` of `run`, which the route takes.
async fn edit(w: &World, run: &str, add: &[String], remove: &[&str]) {
    let body = json!({"edits": [{"runId": run, "add": add, "remove": remove}]}).to_string();
    let (status, v, _) = post(w, ME, "/v1/tags/edit", &[], &body).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["results"][0]["status"], "ok", "{v}");
}

/// The twelve tags the person adds after removing the start's tag, the most the person's list holds.
fn twelve() -> Vec<String> {
    (0..12).map(|i| format!("topic:area-{i}")).collect()
}

/// A run of `ME` started with `--tag topic:x`, whose tag the person removed and, with `fill`, whose list the person then filled with
/// [`twelve`] tags.
async fn tagged_then_edited(w: &World, fill: bool) -> String {
    let run = start(w, "k-1", &tagged(&["topic:x"])).await;
    if fill {
        let all = twelve();
        edit(w, &run, &all[..11], &["topic:x"]).await;
        edit(w, &run, &all[11..], &[]).await;
    } else {
        edit(w, &run, &[], &["topic:x"]).await;
    }
    run
}

fn end_as(w: &World, run: &str, status: &str) {
    let mut runs = w.runs.lock().unwrap();
    let r = runs.get_mut(run).unwrap();
    r.status = serde_json::from_value(json!(status)).unwrap();
    if status == "paused" {
        r.status_reason = Some("total_time: the run used the total time it was given".into());
        r.resume_mode = Some(harness_protocol::goal::ResumeMode::FollowUp);
    }
}

/// The retry of a blocked `run`, or the resume of a paused one (with its delivered bundle), through the real routes.
async fn again(w: &World, run: &str, route: &str) -> (u16, Value) {
    if route == "resume" {
        end_as(w, run, "paused");
        let mut b =
            format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
        b.extend(std::iter::repeat_n(7u8, 2000));
        w.put_object(&s3::verified_bundle_key(run), b);
    } else {
        end_as(w, run, "blocked");
    }
    send(
        w,
        &format!("{route}-{run}"),
        &format!("/v1/runs/{run}/{route}"),
        &json!({}),
    )
    .await
}

#[tokio::test]
async fn d567bfix_a_retry_or_resume_of_a_tagged_run_keeps_the_tag_the_person_removed_removed() {
    for route in ["retry", "resume"] {
        let w = World::new();
        let run = tagged_then_edited(&w, false).await;
        let (status, v) = again(&w, &run, route).await;
        assert_eq!(status, 201, "{route}: {v}");
        let new = v["runId"].as_str().unwrap().to_string();
        assert_ne!(new, run, "{route}");
        let i = item(&w, &new);
        assert_eq!(
            i.run_tags_user, None,
            "{route}: the removed tag stays off: {i:?}"
        );
        assert_eq!(i.run_tags_off, Some(strs(&["topic:x"])), "{route}: {i:?}");
        let list = rows(&w, &[]).await;
        assert_eq!(
            row(&list, &new).unwrap()["tags"],
            json!([]),
            "{route}: the list shows no tag the person removed: {list}"
        );
    }
}

#[tokio::test]
async fn d567bfix_a_retry_or_resume_of_a_run_with_a_full_list_starts_with_that_list() {
    for route in ["retry", "resume"] {
        let w = World::new();
        let run = tagged_then_edited(&w, true).await;
        assert_eq!(item(&w, &run).run_tags_user, Some(twelve()), "{route}");
        let (status, v) = again(&w, &run, route).await;
        assert_eq!(
            status, 201,
            "{route}: a run that holds the most tags can still be retried or resumed: {v}"
        );
        let new = v["runId"].as_str().unwrap().to_string();
        let i = item(&w, &new);
        assert_eq!(i.run_tags_user, Some(twelve()), "{route}: {i:?}");
        assert_eq!(i.run_tags_off, Some(strs(&["topic:x"])), "{route}: {i:?}");
        assert_eq!(i.run_tags_inh.as_deref(), Some(run.as_str()), "{route}");
        assert_eq!(w.started.lock().unwrap().len(), 2, "{route}");
    }
}

#[tokio::test]
async fn d567bfix_a_retry_or_resume_of_a_tagged_run_with_no_lists_to_copy_writes_no_tag() {
    for route in ["retry", "resume"] {
        for gone in [true, false] {
            let w = World::new();
            let run = start(&w, "k-1", &tagged(&["topic:x"])).await;
            // No lists to copy: the linked run's search item is gone, or it holds neither list. The start writes nothing and leaves the copy
            // to the tag branch.
            if gone {
                w.index.lock().unwrap().retain(|_, i| i.run_id != run);
            } else {
                for i in w.index.lock().unwrap().values_mut() {
                    if i.run_id == run {
                        i.run_tags_user = None;
                        i.run_tags_off = None;
                    }
                }
            }
            let writes = w.tag_writes.lock().unwrap().len();
            let (status, v) = again(&w, &run, route).await;
            assert_eq!(status, 201, "{route} gone={gone}: {v}");
            assert_eq!(
                w.tag_writes.lock().unwrap().len(),
                writes,
                "{route} gone={gone}: no tag write for the new run"
            );
        }
    }
}

#[tokio::test]
async fn d567bfix_the_check_of_a_follow_up_counts_the_parent_s_tags_as_its_start_does() {
    let all = twelve();
    let full: Vec<&str> = all.iter().map(String::as_str).collect();
    let mut b = tagged(&["topic:csv-export"]);
    b["continueFrom"] = json!({"runId": SOURCE});
    let mut answers = Vec::new();
    for path in ["/v1/direct/runs/check", "/v1/direct/runs"] {
        let w = world_with_source(&full, &[]);
        let (status, v) = send(&w, "k-1", path, &b).await;
        answers.push((status, v["code"].clone()));
        assert_eq!(
            (status, v["code"].as_str()),
            (422, Some("invalid-tags")),
            "{path}: {v}"
        );
        assert!(w.started.lock().unwrap().is_empty(), "{path}");
        assert_eq!(
            w.runs.lock().unwrap().len(),
            1,
            "{path}: the source run alone"
        );
        assert!(w.idem.lock().unwrap().is_empty(), "{path}: no claim");
        assert_eq!(w.count("blob_put"), 0, "{path}: no blob");
        assert!(
            w.tag_writes.lock().unwrap().is_empty(),
            "{path}: no tag write"
        );
    }
    assert_eq!(
        answers[0], answers[1],
        "the check answers what the start answers"
    );
}

/// Guard (green on the base too): the edit route answers as before.
#[tokio::test]
async fn i567b_the_edit_route_answers_as_before() {
    let w = World::new();
    let run = start(&w, "k-1", &body()).await;
    let edit = |add: &[&str]| json!({"edits": [{"runId": run, "add": add}]}).to_string();
    let (status, v, _) = post(&w, ME, "/v1/tags/edit", &[], &edit(&["topic:billing"])).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"results": [{"runId": run, "status": "ok", "tags": ["topic:billing"]}]})
    );
    let (_, v, _) = post(&w, ME, "/v1/tags/edit", &[], &edit(&["label:x"])).await;
    assert_eq!(v["results"][0]["status"], "invalid", "{v}");
    assert_eq!(
        v["results"][0]["message"],
        format!("{} (label:x)", Reason::UnknownKind.message())
    );
}
