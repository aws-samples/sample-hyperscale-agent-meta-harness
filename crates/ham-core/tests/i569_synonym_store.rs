//! Issue 569: the DynamoDB specs of the synonym dictionary. One item per owner and tag (`PK = OWNER#<sha256 of the principal ARN>`,
//! `SK = TSYN#<sha256 hex of the tag's comparison key>`), written once with `attribute_not_exists` on the sort key; the batch read of the
//! fill and the route's page read the same items. Every spec passes `expr_rejects`, the check the fakes run on what they receive.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::owner_pk;
use ham_core::runtag::dynamo::{
    Av, SYNONYMS_PREFIX, expr_rejects, synonyms_put, synonyms_query, synonyms_sk,
};
use ham_core::runtag::grammar::key_of;
use harness_protocol::target::E2E_ACCOUNT;
use sha2::{Digest, Sha256};

fn hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn person() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/fixture/person")
}

fn syn() -> Vec<String> {
    [
        "logfile reading",
        "error parsing",
        "log analysis",
        "parse errors",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[test]
fn i569_the_item_key_is_the_hash_of_the_comparison_key() {
    assert_eq!(SYNONYMS_PREFIX, "TSYN#");
    let sk = synonyms_sk("topic:log-parsing");
    assert_eq!(sk, format!("TSYN#{}", hex(&key_of("topic:log-parsing"))));
    // Two spellings of one tag (one comparison key) are one item.
    assert_eq!(synonyms_sk("topic:Log-Parsing"), sk);
    assert_ne!(synonyms_sk("topic:billing-export"), sk);
}

#[test]
fn i569_the_put_is_written_once_and_passes_the_rules() {
    let pk = owner_pk(&person());
    let put = synonyms_put(
        &pk,
        "topic:log-parsing",
        &syn(),
        "2026-12-18T00:00:00Z",
        "us.anthropic.claude-haiku-5-5",
        "ts-1",
    );
    assert_eq!(expr_rejects(&put), None);
    assert_eq!(put.condition, "attribute_not_exists(#sk)");
    assert_eq!(put.names.get("#sk").map(String::as_str), Some("SK"));
    assert_eq!(put.item.get("PK"), Some(&Av::S(pk.clone())));
    assert_eq!(
        put.item.get("SK"),
        Some(&Av::S(synonyms_sk("topic:log-parsing")))
    );
    assert_eq!(
        put.item.get("tag"),
        Some(&Av::S("topic:log-parsing".to_string()))
    );
    assert_eq!(put.item.get("syn"), Some(&Av::L(syn())));
    assert_eq!(
        put.item.get("synAt"),
        Some(&Av::S("2026-12-18T00:00:00Z".to_string()))
    );
    assert_eq!(
        put.item.get("synModel"),
        Some(&Av::S("us.anthropic.claude-haiku-5-5".to_string()))
    );
    assert_eq!(put.item.get("synVer"), Some(&Av::S("ts-1".to_string())));
    assert_eq!(put.item.len(), 7, "{:?}", put.item.keys());
}

#[test]
fn i569_a_put_with_an_undefined_name_is_refused() {
    let pk = owner_pk(&person());
    let mut put = synonyms_put(&pk, "tech:rust", &syn(), "t", "m", "ts-1");
    put.names.clear();
    assert!(expr_rejects(&put).is_some());
}

#[test]
fn i569_the_page_query_reads_the_owner_partition_by_prefix_with_no_limit() {
    let pk = owner_pk(&person());
    let q = synonyms_query(&pk);
    assert_eq!(expr_rejects(&q), None);
    assert_eq!(q.key_condition, "#pk = :pk AND begins_with(#sk, :sk)");
    assert_eq!(q.values.get(":pk"), Some(&Av::S(pk)));
    assert_eq!(q.values.get(":sk"), Some(&Av::S("TSYN#".to_string())));
    assert_eq!(q.limit, u32::MAX, "no Limit: DynamoDB's own 1 MB page");
    assert!(q.projection.is_some());
}
