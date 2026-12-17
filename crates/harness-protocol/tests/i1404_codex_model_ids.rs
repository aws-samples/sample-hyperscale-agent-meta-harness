//! Issue 1404: the invocation check takes the Codex model ids. The catalog's Codex rows name the Mantle route `aws-mantle/<base id>`, and
//! `validate_direct_invocation` refused every `/`, so each Codex start was refused (`model.id must be [A-Za-z0-9._:-]+`). The check now takes
//! the one prefix `aws-mantle/` followed by an id of the old characters, in `model.id`, in each failover route and in each route of the
//! content filter chain and its `leavesOut` ids. Every other `/` and an empty id stay refused with the words they had. The catalog's Codex rows
//! are walked from the file, so the catalog and the check cannot drift apart.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DirectInvocationError, DirectInvocationRequest, validate_direct_invocation,
};
use serde_json::{Value, json};

const RUN: &str = "01M4XAB0CDEFGHJKMNPQRSTVWX";
const BUCKET: &str = "hamh-direct-harness-example";

/// The two Codex ids of the catalog at the time of issue 1404.
const CODEX_IDS: [&str; 2] = [
    "aws-mantle/openai.gpt-6.2-sol",
    "aws-mantle/openai.gpt-6.2-astra",
];

/// The ids that stay refused, each with the reason.
const REFUSED: [(&str, &str); 7] = [
    ("aws-mantle/", "the bare prefix"),
    ("aws-mantle/a/b", "a slash in the suffix"),
    ("other/openai.gpt-6.2-sol", "another prefix"),
    ("aws-mantle/aws-mantle/x", "the prefix twice"),
    ("/x", "a slash with no prefix"),
    ("aws-mantle/a b", "a space in the suffix"),
    ("", "an empty id"),
];

const MODEL_WORDS: &str = "model.id must be [A-Za-z0-9._:-]+";
const FAILOVER_WORDS: &str = "each failover route needs an id of [A-Za-z0-9._:-]+, an AWS Region name and windows of at least 1";
const CHAIN_WORDS: &str = "each route of the content filter chain needs an id of [A-Za-z0-9._:-]+, an AWS Region name, windows of at least 1 and leavesOut ids of that form";

fn route(id: &str, protocol: &str) -> Value {
    json!({"id": id, "region": "us-east-1", "protocol": protocol, "contextTokens": 920_000, "maxOutputTokens": 128_000})
}

fn mantle(id: &str) -> Value {
    route(id, "mantle-responses")
}

fn converse(id: &str) -> Value {
    route(id, "converse")
}

/// A valid invocation of a Codex run on `model`, built as the other protocol tests build theirs.
fn body(model: Value) -> Value {
    json!({
        "kind": "direct",
        "runId": RUN,
        "agentId": "direct",
        "turn": 1,
        "runtimeSessionId": format!("{RUN}-direct-g1"),
        "credentials": {
            "Version": 1,
            "AccessKeyId": (["ASIA-test-", "0123456789"].concat()),
            "SecretAccessKey": "test-secret-not-real",
            "SessionToken": "test-session-token-not-real",
            "Expiration": "2026-12-16T19:10:00Z"
        },
        "nonce": "test-nonce-not-real",
        "internalApiUrl": "https://abc.execute-api.us-east-1.amazonaws.com/direct",
        "region": "us-east-1",
        "engine": "codex",
        "model": model,
        "request": {
            "uri": format!("s3://{BUCKET}/runs/{RUN}/input/request.json"),
            "sha256": "9f".repeat(32)
        },
        "repo": {"kind": "s3Bundle", "uri": format!("s3://{BUCKET}/runs/{RUN}/input/repo.bundle")},
        "timeoutS": 27_900
    })
}

fn check(v: Value) -> Result<(), DirectInvocationError> {
    let req: DirectInvocationRequest = serde_json::from_value(v).unwrap();
    validate_direct_invocation(&req)
}

fn with_failover(model: Value, routes: Vec<Value>) -> Value {
    let mut v = body(model);
    v["failover"] = json!(routes);
    v
}

fn with_chain(model: Value, chain: Vec<Value>) -> Value {
    let mut v = body(model);
    v["contentFilterChain"] = json!(chain);
    v
}

fn chain_entry(route: Value, leaves_out: &[&str]) -> Value {
    json!({"route": route, "leavesOut": leaves_out})
}

#[test]
fn i1404_both_codex_ids_pass_as_the_model_id() {
    for id in CODEX_IDS {
        assert_eq!(check(body(mantle(id))), Ok(()), "{id}");
    }
}

#[test]
fn i1404_both_codex_ids_pass_as_failover_routes() {
    let routes = vec![mantle(CODEX_IDS[1]), converse("us.openai.gpt-6.2-sol")];
    assert_eq!(check(with_failover(mantle(CODEX_IDS[0]), routes)), Ok(()));
    let routes = vec![mantle(CODEX_IDS[0])];
    assert_eq!(
        check(with_failover(
            converse("us.anthropic.claude-opus-5-5"),
            routes
        )),
        Ok(())
    );
}

#[test]
fn i1404_both_codex_ids_pass_as_chain_routes_and_leaves_out_ids() {
    // Each Codex id as a route of the chain, and each as an id a route leaves out.
    let chain = vec![
        chain_entry(mantle(CODEX_IDS[0]), &[CODEX_IDS[1]]),
        chain_entry(mantle(CODEX_IDS[1]), &[CODEX_IDS[0], "us.zai.glm-5.3"]),
    ];
    assert_eq!(
        check(with_chain(converse("us.anthropic.claude-opus-5-5"), chain)),
        Ok(())
    );
}

#[test]
fn i1404_every_other_slash_and_an_empty_id_is_refused_with_the_base_words() {
    for (id, why) in REFUSED {
        for r in [mantle(id), converse(id)] {
            let e = check(body(r.clone())).unwrap_err();
            assert_eq!(e, DirectInvocationError::BadModelId, "model {why}: {id:?}");
            assert_eq!(e.to_string(), MODEL_WORDS, "{why}");

            let e = check(with_failover(mantle(CODEX_IDS[0]), vec![r.clone()])).unwrap_err();
            assert_eq!(
                e,
                DirectInvocationError::BadFailoverRoute,
                "failover {why}: {id:?}"
            );
            assert_eq!(e.to_string(), FAILOVER_WORDS, "{why}");

            let e = check(with_chain(
                converse("us.anthropic.claude-opus-5-5"),
                vec![chain_entry(r, &[])],
            ))
            .unwrap_err();
            assert_eq!(
                e,
                DirectInvocationError::BadChainRoute,
                "chain {why}: {id:?}"
            );
            assert_eq!(e.to_string(), CHAIN_WORDS, "{why}");
        }
        let e = check(with_chain(
            converse("us.anthropic.claude-opus-5-5"),
            vec![chain_entry(mantle(CODEX_IDS[0]), &[id])],
        ))
        .unwrap_err();
        assert_eq!(
            e,
            DirectInvocationError::BadChainRoute,
            "leavesOut {why}: {id:?}"
        );
        assert_eq!(e.to_string(), CHAIN_WORDS, "{why}");
    }
}

/// A Mantle id names the Mantle route: on a Converse route it stays refused, as the failover test of protocol 1.34.0 holds for a failover
/// route (`wire_direct_failover.rs`), and the same for the model and a route of the chain. Mantle Chat Completions is a Mantle route too.
#[test]
fn i1404_a_mantle_id_names_a_mantle_route() {
    let id = CODEX_IDS[0];
    assert_eq!(
        check(body(converse(id))),
        Err(DirectInvocationError::BadModelId)
    );
    assert_eq!(
        check(with_failover(
            converse("us.anthropic.claude-opus-5-5"),
            vec![converse(id)]
        )),
        Err(DirectInvocationError::BadFailoverRoute)
    );
    assert_eq!(
        check(with_chain(
            converse("us.anthropic.claude-opus-5-5"),
            vec![chain_entry(converse(id), &[])]
        )),
        Err(DirectInvocationError::BadChainRoute)
    );
    assert_eq!(check(body(route(id, "mantle-chat"))), Ok(()));
}

/// Every Codex row of the shipped catalog, read from the file at test time, passes the check as the run's model with the row's own
/// Region, protocol and windows. A catalog with no Codex row fails here, so a later edit cannot leave the check behind unseen.
#[test]
fn i1404_every_codex_row_of_the_catalog_passes_as_the_model_id() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engine/catalog/models.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let rows: Vec<&Value> = doc["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["engine"] == "codex")
        .collect();
    assert!(!rows.is_empty(), "the catalog has no Codex row");
    for row in rows {
        let model = json!({
            "id": row["id"], "region": row["region"], "protocol": row["protocol"],
            "contextTokens": row["contextTokens"], "maxOutputTokens": row["maxOutputTokens"],
        });
        assert_eq!(check(body(model)), Ok(()), "{}", row["id"]);
    }
}
