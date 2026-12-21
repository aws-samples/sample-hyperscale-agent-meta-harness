//! Issue 569: the tag synonyms of `run-session`. After the join of the name and tag branches, `name-run`
//! fills the synonyms of the run's effective tags; the op `tag-synonyms` does the same for the runs a person's edit added tags to. One batch
//! read of the owner's synonym items, one Converse call for every missing tag, and a write-once item per tag with exactly four phrases.
//! The model is the scripted client of `tests/support/fakes.rs` (it refuses what the live service refuses); the store applies the put's
//! own condition and refuses what DynamoDB refuses (`dynamo::expr_rejects`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::run_index::owner_pk;
use ham_core::runtag::synonyms;
use ham_core::utility::{UtilityPurpose, bedrock_rejects};
use harness_protocol::target::{E2E_ACCOUNT, RunTarget};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::fakes::*;

const PROMPT: &str = "Add exponential backoff retry logic to the S3 uploader with unit tests";
const NAME: &str = "Exponential backoff retry for S3 uploader";
const RETRY4: [&str; 4] = [
    "retry policy",
    "backoff strategy",
    "transient failure",
    "retry loop",
];
const S34: [&str; 4] = ["object storage", "amazon s3", "bucket upload", "blob store"];
const BILL4: [&str; 4] = [
    "invoice export",
    "billing data",
    "payment report",
    "invoice csv",
];

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

/// `<synonyms>{...}` as the live model answers it (the stop sequence cut the closing tag off).
fn answer(body: Value) -> Scripted {
    Scripted::Text(format!("<synonyms>{body}"))
}

/// A run with the name, the tags and the synonyms on: the row holds a record of the tag synonyms, the name answers with `NAME`, the tag
/// branch with `tags`, the synonyms with `syn`.
fn world(tags: &[&str], syn: Vec<Scripted>) -> (Mem, Arc<ScriptedUtilityClient>) {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let client = mem.enable_tagging(vec![Scripted::title(NAME)], vec![Scripted::tags(tags)]);
    client.push_synonym_answers(syn);
    mem.smoke_tag_synonyms();
    mem.set_purposes(&[
        UtilityPurpose::RunName,
        UtilityPurpose::RunTags,
        UtilityPurpose::TagSynonyms,
    ]);
    (mem, client)
}

async fn name_run(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "name-run", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn synonym_lines(mem: &Mem) -> Vec<Value> {
    mem.name_logs()
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["purpose"] == "tag-synonyms")
        .collect()
}

#[tokio::test]
async fn i569_name_run_fills_the_synonyms_after_the_join() {
    let (mem, client) = world(
        &["topic:retry-logic", "tech:aws-s3"],
        vec![answer(json!({"t1": RETRY4, "t2": S34}))],
    );
    let r = name_run(&mem).await;
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["synonyms"], "written", "{r}");
    // The synonym step comes after both branches: its call follows the name's and the tags' calls and the tag write.
    let calls = mem.name_calls();
    let at = |c: &str| {
        calls
            .iter()
            .position(|x| x == c)
            .unwrap_or_else(|| panic!("{c}: {calls:?}"))
    };
    assert!(
        at("converse_synonyms") > at("put_run_tags_auto"),
        "{calls:?}"
    );
    assert!(at("converse_synonyms") > at("put_run_name"), "{calls:?}");
    assert!(at("synonym_lookup") > at("put_run_tags_auto"), "{calls:?}");
    // One call for all the missing tags, the tags as data under request-local ids.
    let sent = client.synonym_requests();
    assert_eq!(sent.len(), 1);
    let mut as_sent = sent[0].body.clone();
    as_sent["modelId"] = json!(sent[0].route);
    assert_eq!(bedrock_rejects(&as_sent), None);
    assert_eq!(
        sent[0].body,
        synonyms::request(
            &json!({"thinking": {"type": "disabled"}}),
            &strings(&["topic:retry-logic", "tech:aws-s3"])
        )
    );
    assert_eq!(
        mem.synonyms_of(OWNER, "topic:retry-logic"),
        Some(strings(&RETRY4))
    );
    assert_eq!(mem.synonyms_of(OWNER, "tech:aws-s3"), Some(strings(&S34)));
    let item = &mem.synonym_items(OWNER)[0];
    assert_eq!(item.get("synVer").map(String::as_str), Some("ts-1"));
    assert!(item.contains_key("synAt") && item.contains_key("synModel"));
}

#[tokio::test]
async fn i569_the_tag_branch_keeps_its_twenty_seconds() {
    // The synonyms take nothing from the tag branch: its limit is the purpose's own 20 s, and the synonyms have one of their own after it.
    let namer = run_session::name_run::Namer::off();
    assert_eq!(namer.tag_budget.total, Duration::from_secs(20));
    assert_eq!(
        UtilityPurpose::RunTags.op_deadline(),
        Duration::from_secs(20)
    );
    assert_eq!(
        namer.synonym_budget.total,
        UtilityPurpose::TagSynonyms.op_deadline()
    );
    // A synonym call that hangs leaves the name and the tags as they were written.
    let (mem, _client) = world(&["topic:retry-logic"], vec![Scripted::Hang, Scripted::Hang]);
    mem.set_synonym_budget(run_session::tag_synonyms::SynonymBudget {
        attempt: Duration::from_millis(150),
        attempts: 2,
        backoff_min: Duration::from_millis(1),
        backoff_max: Duration::from_millis(3),
        total: Duration::from_secs(5),
        op_total: Duration::from_secs(10),
    });
    let started = Instant::now();
    let r = name_run(&mem).await;
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(r["named"], "ai");
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["synonyms"], "none");
    assert!(mem.synonym_items(OWNER).is_empty());
}

#[tokio::test]
async fn i569_project_only_and_start_tag_runs_fill_with_run_tags_off() {
    // run-tags off: the name and the synonyms are served. The run shows its derived project and the person's start tags.
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let client = mem.enable_tagging(vec![Scripted::title(NAME)], vec![]);
    client.push_synonym_answers(vec![answer(json!({"t1": BILL4}))]);
    mem.smoke_tag_synonyms();
    mem.set_purposes(&[UtilityPurpose::RunName, UtilityPurpose::TagSynonyms]);
    mem.seed_tag_item(TagItem {
        user: strings(&["project:billing-export"]),
        rev: Some(1),
        ..TagItem::default()
    });
    let r = name_run(&mem).await;
    assert!(r.get("tagged").is_none(), "the tag branch is off: {r}");
    assert_eq!(r["synonyms"], "written", "{r}");
    assert!(client.tag_requests().is_empty());
    assert_eq!(client.synonym_requests().len(), 1);
    assert_eq!(
        mem.synonyms_of(OWNER, "project:billing-export"),
        Some(strings(&BILL4))
    );
}

#[tokio::test]
async fn i569_unsmoked_unlisted_or_off_makes_no_model_call() {
    // The row holds no record of the purpose (the shipped row): skipped, no read, no call.
    let (mem, client) = world(&["topic:retry-logic"], vec![]);
    mem.set_utility_model(Some(
        ham_core::utility::UtilityModels::builtin()
            .default_model()
            .clone(),
    ));
    let r = name_run(&mem).await;
    assert_eq!(r["synonyms"], "skipped");
    assert_eq!(r["synonymReason"], "not_smoked");
    assert!(client.synonym_requests().is_empty());
    assert!(mem.synonym_lookups().is_empty());
    let lines = synonym_lines(&mem);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["outcome"], "skipped");

    // The purpose is not listed: the step does not run at all (no read, no call, no line).
    let (mem, client) = world(&["topic:retry-logic"], vec![]);
    mem.set_purposes(&[UtilityPurpose::RunName, UtilityPurpose::RunTags]);
    let r = name_run(&mem).await;
    assert!(r.get("synonyms").is_none(), "{r}");
    assert!(client.synonym_requests().is_empty());
    assert!(mem.synonym_lookups().is_empty());
    assert!(synonym_lines(&mem).is_empty());

    // run-tags off and tag-synonyms off: the name alone, and no model call of either.
    let (mem, client) = world(&["topic:retry-logic"], vec![]);
    mem.set_purposes(&[UtilityPurpose::RunName]);
    let r = name_run(&mem).await;
    assert_eq!(r, json!({"named": "ai", "reason": "-"}));
    assert!(client.synonym_requests().is_empty() && client.tag_requests().is_empty());
}

#[tokio::test]
async fn i569_an_existing_entry_is_not_asked_again_and_one_call_takes_the_rest() {
    let (mem, client) = world(
        &["topic:retry-logic", "tech:aws-s3", "topic:backoff"],
        vec![answer(
            json!({"t1": S34, "t2": ["wait time", "delay growth", "exponential delay", "retry spacing"]}),
        )],
    );
    mem.seed_synonyms(OWNER, "topic:retry-logic", &RETRY4);
    let r = name_run(&mem).await;
    assert_eq!(r["synonyms"], "written");
    let sent = client.synonym_requests();
    assert_eq!(sent.len(), 1, "one call for all the missing tags");
    let user = sent[0].body["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!user.contains("retry-logic"), "{user}");
    assert!(
        user.contains("tech:aws-s3") && user.contains("topic:backoff"),
        "{user}"
    );
    let lookups = mem.synonym_lookups();
    assert_eq!(lookups.len(), 1);
    assert_eq!(lookups[0].0, owner_pk(OWNER));
    // The entry that existed is untouched; the two new ones are stored.
    assert_eq!(
        mem.synonyms_of(OWNER, "topic:retry-logic"),
        Some(strings(&RETRY4))
    );
    assert_eq!(mem.synonym_items(OWNER).len(), 3);

    // The same event again: every tag has its entry, so nothing is asked.
    let again = name_run(&mem).await;
    assert_eq!(again["synonyms"], "kept");
    assert_eq!(client.synonym_requests().len(), 1, "no second call");
}

#[tokio::test]
async fn i569_an_unprocessed_key_is_not_sent() {
    let (mem, client) = world(
        &["topic:retry-logic", "tech:aws-s3"],
        vec![answer(json!({"t1": S34}))],
    );
    // Both reads leave the key of topic:retry-logic unprocessed: it is unknown, not missing.
    mem.leave_unprocessed(vec![
        strings(&["topic:retry-logic"]),
        strings(&["topic:retry-logic"]),
    ]);
    let r = name_run(&mem).await;
    assert_eq!(r["synonyms"], "written");
    let user = client.synonym_requests()[0].body["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!user.contains("retry-logic"), "{user}");
    assert_eq!(mem.synonyms_of(OWNER, "topic:retry-logic"), None);
    let line = &synonym_lines(&mem)[0];
    assert_eq!(line["unknown"], 1);
    assert_eq!(line["asked"], 1);
}

#[tokio::test]
async fn i569_a_short_answer_stores_nothing_for_that_tag() {
    let (mem, _client) = world(
        &["topic:retry-logic", "tech:aws-s3"],
        vec![answer(
            json!({"t1": ["retry policy", "backoff strategy", "retry loop"], "t2": S34}),
        )],
    );
    let r = name_run(&mem).await;
    assert_eq!(r["synonyms"], "written");
    assert_eq!(mem.synonyms_of(OWNER, "topic:retry-logic"), None);
    assert_eq!(mem.synonyms_of(OWNER, "tech:aws-s3"), Some(strings(&S34)));
    assert_eq!(synonym_lines(&mem)[0]["short"], 1);
}

#[tokio::test]
async fn i569_two_concurrent_fills_store_one_answer() {
    let (mem, client) = world(
        &["topic:retry-logic"],
        vec![
            answer(json!({"t1": RETRY4})),
            answer(json!({"t1": ["other one", "other two", "other three", "other four"]})),
        ],
    );
    let op: Op = serde_json::from_value(json!({"op": "tag-synonyms", "runIds": [RUN]})).unwrap();
    // The tag branch runs first so the run shows its tag; then two fills race.
    name_run_tags_only(&mem).await;
    let (one, two) = (mem.deps(), mem.deps());
    let (a, b) = tokio::join!(handle(&one, &op), handle(&two, &op));
    a.unwrap();
    b.unwrap();
    assert_eq!(
        client.synonym_requests().len(),
        2,
        "each fill missed the tag and asked"
    );
    let puts = mem.synonym_puts();
    assert_eq!(puts.iter().filter(|p| p.2).count(), 1, "{puts:?}");
    assert_eq!(mem.synonym_items(OWNER).len(), 1);
}

/// Writes the run's automatic tags through the tag branch alone, so the run shows them.
async fn name_run_tags_only(mem: &Mem) {
    mem.set_purposes(&[UtilityPurpose::RunTags]);
    let op: Op = serde_json::from_value(json!({"op": "name-run", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await.unwrap();
    mem.set_purposes(&[
        UtilityPurpose::RunName,
        UtilityPurpose::RunTags,
        UtilityPurpose::TagSynonyms,
    ]);
}

#[tokio::test]
async fn i569_the_log_line_holds_no_tag_text() {
    let (mem, _client) = world(
        &["topic:retry-logic", "tech:aws-s3"],
        vec![answer(json!({"t1": RETRY4, "t2": S34}))],
    );
    name_run(&mem).await;
    let lines = synonym_lines(&mem);
    assert_eq!(lines.len(), 1);
    let text = lines[0].to_string();
    for word in [
        "retry",
        "aws-s3",
        "s3",
        "topic:",
        "tech:",
        "backoff",
        "object storage",
        "<synonyms>",
        "uploader",
    ] {
        assert!(!text.contains(word), "{word} in {text}");
    }
    for member in [
        "purpose",
        "promptVersion",
        "runId",
        "outcome",
        "reason",
        "tags",
        "asked",
        "stored",
        "callMs",
        "inputTokens",
        "outputTokens",
    ] {
        assert!(lines[0].get(member).is_some(), "{member} in {text}");
    }
    assert_eq!(lines[0]["stored"], 2);
}

#[tokio::test]
async fn i569_the_op_reads_each_run_under_its_own_owner() {
    let (mem, client) = world(&["topic:retry-logic"], vec![]);
    name_run_tags_only(&mem).await;
    // A second run of another owner, with its own search item and tag.
    let other_owner = format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/someone-else");
    let other = "01M4X3Q7R9S0V1W2X3Y4Z5A6C9";
    mem.seed_parent_of(
        &other_owner,
        other,
        TagItem {
            user: strings(&["tech:aws-s3"]),
            rev: Some(1),
            ..TagItem::default()
        },
    );
    client.push_synonym_answers(vec![
        answer(json!({"t1": RETRY4})),
        answer(json!({"t1": S34})),
    ]);
    let op: Op = serde_json::from_value(
        json!({"op": "tag-synonyms", "runIds": [RUN, other, RUN, "not-a-run"]}),
    )
    .unwrap();
    let r = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(r["synonyms"][RUN], "written", "{r}");
    assert_eq!(r["synonyms"][other], "written", "{r}");
    // Each run's tags went to its own owner's partition, and nothing crossed.
    assert_eq!(
        mem.synonyms_of(OWNER, "topic:retry-logic"),
        Some(strings(&RETRY4))
    );
    assert_eq!(
        mem.synonyms_of(&other_owner, "tech:aws-s3"),
        Some(strings(&S34))
    );
    assert_eq!(mem.synonyms_of(OWNER, "tech:aws-s3"), None);
    assert_eq!(mem.synonyms_of(&other_owner, "topic:retry-logic"), None);
    let partitions: Vec<String> = mem.synonym_lookups().into_iter().map(|l| l.0).collect();
    assert_eq!(
        partitions,
        [owner_pk(OWNER), owner_pk(&other_owner)],
        "each id once, a bad id never read"
    );

    // The purpose not listed: the op answers off and reads nothing.
    let (mem, _client) = world(&["topic:retry-logic"], vec![]);
    mem.set_purposes(&[UtilityPurpose::RunName, UtilityPurpose::RunTags]);
    let r = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(r["synonyms"], "off");
    assert!(mem.synonym_lookups().is_empty());
}

#[tokio::test]
async fn i569_the_op_on_a_row_without_the_record_reads_no_run() {
    // The shipped row holds no record of the purpose: every run of the op is skipped with not_smoked, before any read of the run or its
    // search item, as the fill of name-run is.
    let (mem, client) = world(&["topic:retry-logic"], vec![]);
    mem.set_utility_model(Some(
        ham_core::utility::UtilityModels::builtin()
            .default_model()
            .clone(),
    ));
    let before = mem.name_calls().len();
    let op: Op = serde_json::from_value(json!({"op": "tag-synonyms", "runIds": [RUN]})).unwrap();
    let r = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(r["synonyms"][RUN], "skipped", "{r}");
    let calls: Vec<String> = mem.name_calls()[before..].to_vec();
    assert!(
        !calls.iter().any(|c| c == "get_run" || c == "run_tag_lists"),
        "no read of the run or its search item: {calls:?}"
    );
    assert!(mem.synonym_lookups().is_empty());
    assert!(client.synonym_requests().is_empty());
    let lines = synonym_lines(&mem);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["reason"], "not_smoked");
    assert_eq!(lines[0]["runId"], RUN);
}

#[tokio::test]
async fn i569_the_invocation_line_of_the_op_names_no_run() {
    // The op names many runs, so its own invocation line names none, as help-prompt's does; each fill line names its run.
    let (mem, _client) = world(&["topic:retry-logic"], vec![]);
    let (_r, logged) = run_session::lambda::serve_event(
        &mem.deps(),
        json!({"op": "tag-synonyms", "runIds": [RUN]}),
    )
    .await;
    assert_eq!(logged.op, "tag-synonyms");
    assert_eq!(logged.run_id, None, "{}", logged.line());
}
