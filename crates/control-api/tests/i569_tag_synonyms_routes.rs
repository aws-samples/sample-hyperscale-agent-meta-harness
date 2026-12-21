//! Issue 569: the two control-api halves of the tag synonyms. After a tag edit is planned and written,
//! one asynchronous invoke (InvocationType Event) of run-session's op `tag-synonyms` names the runs whose edit added a tag; its failure never
//! changes the edit's answer, which stays byte for byte what it was. `GET /v1/tags/synonyms` pages through the caller's own synonym items.
//! The tests drive the real handler over the in-memory world of `tests/chat_support`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, World, at, get, post, run_item, ulid};
use control_api::handler::StoreError;
use ham_core::run_index::RunIndexItem;
use ham_core::runtag::wire::TagSynonymsResponse;
use serde_json::{Value, json};

fn tagged(w: &World, owner: &str, i: u64) -> String {
    let id = ulid(i);
    w.add_run(run_item(
        &id,
        owner,
        "complete",
        &at(i),
        json!({"mode": "s3-only"}),
    ));
    w.add_index(
        owner,
        RunIndexItem {
            run_id: id.clone(),
            created_at: at(i),
            prompt_head: format!("Write the parser number {i}"),
            repository: "s3-only".into(),
            last_activity: at(i),
            ..RunIndexItem::default()
        },
    );
    id
}

async fn edit(w: &World, edits: Value) -> (u16, String, Vec<String>) {
    let body = json!({"edits": edits}).to_string();
    let (out, logs) = control_api::handler::handle_logged(
        chat_support::request(ME, "POST", "/v1/tags/edit", &[], &body),
        &chat_support::deps(w),
    )
    .await;
    (out.status, out.body, logs)
}

#[tokio::test]
async fn i569_forty_edited_runs_make_one_event() {
    let w = World::new();
    w.enable_synonym_dispatch();
    let ids: Vec<String> = (1..=40).map(|i| tagged(&w, ME, i)).collect();
    let edits: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(n, id)| {
            if n == 3 {
                json!({"runId": id, "remove": ["tech:java"]})
            } else {
                json!({"runId": id, "add": ["topic:log-parsing"]})
            }
        })
        .collect();
    let (status, _, _) = edit(&w, json!(edits)).await;
    assert_eq!(status, 200);
    let sent = w.synonym_dispatches();
    assert_eq!(sent.len(), 1, "one invoke per request: {sent:?}");
    let expected: Vec<String> = ids
        .iter()
        .enumerate()
        .filter(|(n, _)| *n != 3)
        .map(|(_, id)| id.clone())
        .collect();
    assert_eq!(
        sent[0], expected,
        "the runs whose edit added a tag, in request order"
    );
}

#[tokio::test]
async fn i569_an_edit_that_adds_nothing_sends_none() {
    let w = World::new();
    w.enable_synonym_dispatch();
    let a = tagged(&w, ME, 1);
    let b = tagged(&w, ME, 2);
    // A removal, an invalid add and a run of another owner: no run gained a tag.
    let other = tagged(&w, OTHER, 3);
    let (status, _, _) = edit(
        &w,
        json!([
            {"runId": a, "remove": ["tech:java"]},
            {"runId": b, "add": ["foo:bar"]},
            {"runId": other, "add": ["topic:log-parsing"]},
        ]),
    )
    .await;
    assert_eq!(status, 200);
    assert!(w.synonym_dispatches().is_empty());
    // A replay of an add that is already there changes nothing and sends nothing either.
    edit(&w, json!([{"runId": a, "add": ["topic:csv"]}])).await;
    assert_eq!(w.synonym_dispatches().len(), 1);
    edit(&w, json!([{"runId": a, "add": ["topic:csv"]}])).await;
    assert_eq!(
        w.synonym_dispatches().len(),
        1,
        "an unchanged edit sends nothing"
    );
}

#[tokio::test]
async fn i569_a_dispatch_failure_keeps_the_reply_byte_for_byte() {
    let edits = |id: &str| json!([{"runId": id, "add": ["topic:log-parsing"]}]);
    // No function configured: the base's behaviour, nothing sent.
    let plain = World::new();
    let id = tagged(&plain, ME, 1);
    let (status, body, _) = edit(&plain, edits(&id)).await;
    assert_eq!(status, 200);
    assert!(
        plain.synonym_dispatches().is_empty(),
        "no function configured sends nothing"
    );
    // A dispatch that fails: the same bytes, and a log line of fixed words.
    let failing = World::new();
    failing.enable_synonym_dispatch();
    failing.fail_synonym_dispatch(StoreError::Unavailable(
        "the helper function could not be invoked (ThrottlingException)".into(),
    ));
    let id2 = tagged(&failing, ME, 1);
    assert_eq!(id, id2);
    let (status2, body2, logs) = edit(&failing, edits(&id2)).await;
    assert_eq!(status2, status);
    assert_eq!(body2, body, "the edit's answer does not move");
    assert!(
        logs.iter()
            .any(|l| l.contains("tag synonyms were not requested")),
        "{logs:?}"
    );
    assert!(logs.iter().all(|l| !l.contains("log-parsing")), "{logs:?}");
}

async fn synonyms(w: &World, caller: &str, token: Option<&str>) -> (u16, Value) {
    let query: Vec<(&str, &str)> = token.map(|t| vec![("nextToken", t)]).unwrap_or_default();
    get(w, caller, "/v1/tags/synonyms", &query).await
}

#[tokio::test]
async fn i569_the_route_lists_only_the_callers_entries() {
    let w = World::new();
    w.add_synonyms(
        ME,
        "topic:log-parsing",
        &[
            "logfile reading",
            "error parsing",
            "log analysis",
            "parse errors",
        ],
    );
    w.add_synonyms(
        ME,
        "tech:rust",
        &[
            "systems language",
            "cargo crate",
            "borrow checker",
            "rustlang",
        ],
    );
    w.add_synonyms(
        OTHER,
        "topic:billing-export",
        &[
            "invoice export",
            "billing data",
            "payment report",
            "invoice csv",
        ],
    );
    let (status, body) = synonyms(&w, ME, None).await;
    assert_eq!(status, 200, "{body}");
    let page: TagSynonymsResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(page.synonyms.len(), 2, "{body}");
    assert_eq!(page.synonyms["topic:log-parsing"][0], "logfile reading");
    assert!(!page.synonyms.contains_key("topic:billing-export"));
    assert_eq!(page.next_token, None);
    assert!(
        body.get("nextToken").is_none(),
        "no member on the last page: {body}"
    );
}

#[tokio::test]
async fn i569_pages_follow_and_a_foreign_next_token_answers_400() {
    let w = World::new();
    w.set_synonym_page_size(1);
    w.add_synonyms(
        ME,
        "topic:log-parsing",
        &[
            "logfile reading",
            "error parsing",
            "log analysis",
            "parse errors",
        ],
    );
    w.add_synonyms(
        ME,
        "tech:rust",
        &[
            "systems language",
            "cargo crate",
            "borrow checker",
            "rustlang",
        ],
    );
    w.add_synonyms(
        OTHER,
        "topic:billing-export",
        &[
            "invoice export",
            "billing data",
            "payment report",
            "invoice csv",
        ],
    );
    let (status, first) = synonyms(&w, ME, None).await;
    assert_eq!(status, 200);
    let token = first["nextToken"].as_str().unwrap().to_string();
    let (status, second) = synonyms(&w, ME, Some(&token)).await;
    assert_eq!(status, 200, "{second}");
    let mut both: Vec<String> = first["synonyms"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    both.extend(second["synonyms"].as_object().unwrap().keys().cloned());
    both.sort();
    assert_eq!(both, ["tech:rust", "topic:log-parsing"]);
    // The caller's token in another caller's hands, and a token that is no token: refused.
    let (status, body) = synonyms(&w, OTHER, Some(&token)).await;
    assert_eq!(status, 400, "{body}");
    let (other_status, other_first) = synonyms(&w, OTHER, None).await;
    assert_eq!(other_status, 200);
    assert!(
        other_first["synonyms"]
            .get("topic:billing-export")
            .is_some()
    );
    for bad in ["not-a-token", "eyJ4IjoxfQ"] {
        let (status, body) = synonyms(&w, ME, Some(bad)).await;
        assert_eq!(status, 400, "{bad}: {body}");
    }
}

#[tokio::test]
async fn i569_an_empty_dictionary_answers_an_empty_map() {
    let w = World::new();
    let (status, body) = synonyms(&w, ME, None).await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"synonyms": {}}));
    // The route is a GET: another method is refused as the other routes refuse it.
    let (status, _, _) = post(&w, ME, "/v1/tags/synonyms", &[], "{}").await;
    assert_eq!(status, 405);
}
